use super::*;
use acheflow_media_api::{
    control::RemoteChatRoute, server_membership::ServerRoster,
    server_workspace::SharedExecutorRules,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

const ADVERTISEMENT_MS: u64 = 4_000;
pub(super) const COMMAND_MS: u64 = 30_000;
const RETENTION_MS: u64 = 600_000;
const MAX_JOBS: usize = 1024;
const MAX_DIRECTORY: usize = 512;

#[derive(Default)]
pub(super) struct Broker {
    workspace: String,
    epoch: String,
    ads: BTreeMap<String, Advertisement>,
    jobs: BTreeMap<(String, String), Arc<Job>>,
}

struct Advertisement {
    expires: u64,
    senders: Vec<ChatSender>,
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
    state: JobState,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
enum JobState {
    Pending(SendRequest),
    Taken,
    Done(SendOutcome),
}

impl Broker {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn exchange_durable(
        &mut self,
        store: &store::Store,
        actor: &str,
        roster: &ServerRoster,
        request: Exchange,
        rules: &SharedExecutorRules,
        now: u64,
    ) -> Result<ExchangePage, Error> {
        if self.workspace != request.workspace_id || self.epoch.is_empty() {
            let rows: Vec<(String, Job)> = store.load(&request.workspace_id, "broker")?;
            if rows.len() > MAX_JOBS {
                return Err(store::unavailable());
            }
            let mut loaded = Self {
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
                    JobState::Pending(_) => SendOutcome::Rejected {},
                    JobState::Taken => SendOutcome::Unknown {},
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
        let page = self.exchange(actor, roster, request, rules, now);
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
        store.save(&self.workspace, "broker", &rows)
    }

    pub fn exchange(
        &mut self,
        actor: &str,
        roster: &ServerRoster,
        request: Exchange,
        rules: &SharedExecutorRules,
        now: u64,
    ) -> ExchangePage {
        if self.workspace != request.workspace_id || self.epoch.is_empty() {
            *self = Self {
                workspace: request.workspace_id,
                epoch: acheflow_media_api::workspace::new_token(),
                ..Self::default()
            };
        }
        let member = |id: &str| {
            id == roster.coordinator_id || roster.members.iter().any(|entry| entry.id == id)
        };
        self.ads.retain(|id, ad| ad.expires > now && member(id));
        self.jobs.retain(|_, job| job.purge > now);
        for ((source, _), job) in &mut self.jobs {
            if matches!(job.state, JobState::Pending(_))
                && (!member(source) || !member(&job.route.server_id))
            {
                Arc::make_mut(job).state = JobState::Done(SendOutcome::Rejected {});
            }
        }

        // Reports from a worker can only finish work previously issued to that node.
        for report in request.reports {
            if report.coordinator_id != roster.coordinator_id {
                continue;
            }
            if let Some(job) = self.jobs.values_mut().find(|job| {
                job.id == report.id
                    && matches!(
                        job.state,
                        JobState::Taken | JobState::Done(SendOutcome::Unknown {})
                    )
                    && job.route.server_id == actor
                    && job.route.node_epoch == report.node_epoch
            }) {
                Arc::make_mut(job).state = JobState::Done(report.outcome);
            }
        }

        let name = roster
            .members
            .iter()
            .find(|entry| entry.id == actor)
            .map(|entry| entry.name.clone());
        let advertisement = request
            .senders
            .into_iter()
            .map(|mut sender| {
                sender.server_name = name.clone();
                sender.sender.route = Some(RemoteChatRoute {
                    server_id: actor.to_owned(),
                    coordinator_id: roster.coordinator_id.clone(),
                    coordinator_epoch: self.epoch.clone(),
                    node_epoch: request.node_epoch.clone(),
                });
                sender
            })
            .collect();
        self.ads.insert(
            actor.into(),
            Advertisement {
                expires: now.saturating_add(ADVERTISEMENT_MS),
                senders: advertisement,
            },
        );

        for job in self.jobs.values_mut() {
            if job.expires <= now {
                let state = match job.state {
                    JobState::Pending(_) => JobState::Done(SendOutcome::Rejected {}),
                    JobState::Taken => JobState::Done(SendOutcome::Unknown {}),
                    JobState::Done(_) => continue,
                };
                Arc::make_mut(job).state = state;
            }
        }

        let mut results = Vec::new();
        for send in request.outgoing {
            let key = (actor.to_owned(), send.request_id.clone());
            let existing = self.jobs.get(&key);
            let request_id = send.request_id.clone();
            let expires = send
                .request_id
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
                } else {
                    None
                }
            } else if let Some(route) = &send.sender.route
                && route.coordinator_id == roster.coordinator_id
                && route.coordinator_epoch == self.epoch
            {
                if let Some(expires) = expires
                    && self.jobs.len() < MAX_JOBS
                    && self.eligible(&send, rules)
                {
                    self.jobs.insert(
                        key,
                        Arc::new(Job {
                            id: work_id(actor, &send.request_id),
                            request_id: send.request_id.clone(),
                            fingerprint,
                            route: route.clone(),
                            expires,
                            purge: now.saturating_add(RETENTION_MS),
                            state: JobState::Pending(send),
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
        for job in self.jobs.values_mut() {
            if take.len() == BATCH {
                break;
            }
            if job.route.server_id == actor
                && let JobState::Pending(send) = &job.state
            {
                if select(&self.ads, send).is_some_and(|sender| allowed(rules, sender)) {
                    take.push(AssignedSend {
                        workspace_id: self.workspace.clone(),
                        id: job.id.clone(),
                        send: send.clone(),
                        expires_at_ms: job.expires,
                    });
                    // Persist the handoff before returning it, and discard the queued plaintext.
                    Arc::make_mut(job).state = JobState::Taken;
                } else {
                    Arc::make_mut(job).state = JobState::Done(SendOutcome::Rejected {});
                }
            }
        }
        let senders = self
            .ads
            .iter()
            .filter(|(id, _)| id.as_str() != actor)
            .flat_map(|(_, ad)| ad.senders.iter())
            .filter(|sender| allowed(rules, sender))
            .take(MAX_DIRECTORY)
            .cloned()
            .collect();
        ExchangePage {
            workspace_id: self.workspace.clone(),
            senders,
            take,
            results,
        }
    }

    fn eligible(&self, send: &SendRequest, rules: &SharedExecutorRules) -> bool {
        select(&self.ads, send).is_some_and(|sender| allowed(rules, sender))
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

fn allowed(rules: &SharedExecutorRules, sender: &ChatSender) -> bool {
    let Some((provider, channel)) = sender.target.split_once(':') else {
        return false;
    };
    rules.grants().is_none_or(|grants| {
        grants.iter().any(|grant| {
            grant.provider == provider
                && grant.channel_id == channel
                && grant.account_id == sender.account_id
                && grant.capabilities.contains(&Capability::ChatSend)
        })
    })
}

fn send_fingerprint(send: &SendRequest) -> [u8; 32] {
    let bytes = serde_json::to_vec(send).expect("chat command is serializable");
    openssl::sha::sha256(&bytes)
}

fn work_id(source: &str, request_id: &str) -> String {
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
            version: VERSION,
            workspace_id: "project".into(),
            node_epoch: "fixture-node-epoch".into(),
            senders,
            outgoing,
            reports,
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

    #[test]
    fn durable_handoff_is_saved_before_delivery_and_recovery_only_returns_outcomes() {
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("remote-chat");
        let store = store::Store::new(path.clone());
        let failed_path = directory.path().with_extension("not-a-directory");
        std::fs::write(&failed_path, "blocked").unwrap();
        let blocked = store::Store::new(failed_path);
        let roster = ServerRoster {
            quorum_keys: Default::default(),
            quorum_agreement_keys: Default::default(),
            network_id: None,
            anchors: Default::default(),
            coordinator_id: "coordinator".into(),
            revision: 1,
            members: vec![ServerMember {
                id: "worker".into(),
                name: "Live".into(),
                role: ServerRole::Live,
            }],
        };
        let rules = SharedExecutorRules::Local;
        let mut broker = Broker::default();
        broker
            .exchange_durable(
                &store,
                "worker",
                &roster,
                request(vec![worker()], vec![], vec![]),
                &rules,
                1_000,
            )
            .unwrap();
        let available = broker
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(vec![], vec![], vec![]),
                &rules,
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
                &rules,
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
                    &rules,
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
                &rules,
                1_003,
            )
            .unwrap();
        assert_eq!(taken.take.len(), 2);
        let stored = std::fs::read_to_string(path.join("project.broker.json")).unwrap();
        assert!(!stored.contains("persist this send"));
        let confirmed = taken
            .take
            .iter()
            .find(|job| job.send.request_id == "1001:confirmed")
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
                        outcome: SendOutcome::Sent {
                            external_id: Some("platform-receipt".into()),
                        },
                    }],
                ),
                &rules,
                1_004,
            )
            .unwrap();
        broker
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(vec![], vec![send("never-taken")], vec![]),
                &rules,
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
                &rules,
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
                &rules,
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
        let roster = ServerRoster {
            quorum_keys: Default::default(),
            quorum_agreement_keys: Default::default(),
            network_id: None,
            anchors: Default::default(),
            coordinator_id: "coordinator".into(),
            revision: 1,
            members: vec![ServerMember {
                id: "worker".into(),
                name: "Live".into(),
                role: ServerRole::Live,
            }],
        };
        let rules = SharedExecutorRules::Local;
        let mut broker = Broker::default();
        broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![]),
            &rules,
            1_000,
        );
        let source_page = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            &rules,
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
            &rules,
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
                        &rules,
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
            &rules,
            1_003,
        );
        assert_eq!(taken.take.len(), 1);
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    &rules,
                    1_004
                )
                .take
                .is_empty()
        );
        let report = Report {
            id: taken.take[0].id.clone(),
            coordinator_id: "coordinator".into(),
            node_epoch: "fixture-node-epoch".into(),
            outcome: SendOutcome::Sent {
                external_id: Some("fixture-message".into()),
            },
        };
        assert!(
            broker
                .exchange(
                    "coordinator",
                    &roster,
                    request(vec![], vec![send.clone()], vec![report.clone()]),
                    &rules,
                    1_005
                )
                .results
                .is_empty()
        );
        broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![report]),
            &rules,
            1_006,
        );
        let received = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send.clone()], vec![]),
            &rules,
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
            &rules,
            1_008,
        );
        let retry = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            &rules,
            1_009,
        );
        assert_eq!(retry.results[0].outcome, SendOutcome::Unknown {});
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    &rules,
                    1_010
                )
                .take
                .is_empty()
        );

        let fresh = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            &rules,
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
                    &rules,
                    1_011
                )
                .results
                .is_empty()
        );
        let revoked = SharedExecutorRules::Restricted { grants: vec![] };
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    &revoked,
                    1_012
                )
                .take
                .is_empty()
        );
        let rejected = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            &revoked,
            1_013,
        );
        assert_eq!(rejected.results[0].outcome, SendOutcome::Rejected {});

        let fresh = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            &rules,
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
            &rules,
            1_014,
        );
        let mut restarted = request(vec![worker()], vec![], vec![]);
        restarted.node_epoch = "worker-restarted".into();
        assert!(
            broker
                .exchange("worker", &roster, restarted, &rules, 1_015)
                .take
                .is_empty()
        );
        let rejected = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            &rules,
            1_016,
        );
        assert_eq!(rejected.results[0].outcome, SendOutcome::Rejected {});
    }
}
