//! The vote side of the OpenRaft network adapter. A caller supplies the Raft
//! node, its vetted group configuration and its lifetime.
use super::*;
use crate::quorum::relay::QuorumNode;
use crate::quorum::{ReplicatedState, StateMachine};
use futures_util::{StreamExt, stream};
use openraft::errors::{RPCError, Unreachable};
use openraft::network::RPCOption;
use openraft::raft::{VoteRequest, VoteResponse};
use openraft::type_config::alias::SnapshotMetaOf;
use openraft::{Raft, RaftTypeConfig};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type LeaderId = <VoteConfig as RaftTypeConfig>::LeaderId;
type Vote = <VoteConfig as RaftTypeConfig>::Vote;
type Membership = openraft::Membership<String, QuorumNode>;
mod replication_rpc;
pub use replication_rpc::RelayNetworkFactory;
const MAX_IN_FLIGHT: usize = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The two halves of vote routing share one receive loop per workspace voter.
pub struct ElectionRelay<V: Voter> {
    voter: Arc<V>,
    group: QuorumGroup,
    local_id: String,
    members: BTreeMap<String, QuorumNode>,
    client: Client,
    pending: Mutex<BTreeMap<String, Pending>>,
    pump: tokio::sync::Mutex<()>,
    replication: replication_rpc::Exchange,
}

struct Pending {
    target: String,
    response: oneshot::Sender<VoteResponse<VoteConfig>>,
}

struct PendingRequest<'a> {
    id: String,
    requests: &'a Mutex<BTreeMap<String, Pending>>,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        if let Ok(mut requests) = self.requests.lock() {
            requests.remove(&self.id);
        }
    }
}

/// Vote RPCs to a particular peer. The network factory can pair this with its
/// log and snapshot replication implementation.
pub struct ElectionLink<V: Voter> {
    relay: Arc<ElectionRelay<V>>,
    target: String,
}

impl<V: Voter + Send> ElectionRelay<V> {
    pub fn new(voter: Arc<V>, group: QuorumGroup) -> io::Result<Arc<Self>> {
        let (local_id, roster, voters) = voter.quorum_view(&group)?;
        let members = voters
            .server_ids
            .into_iter()
            .map(|id| {
                let node = QuorumNode::from_roster(&roster, &id).ok_or_else(membership_changed)?;
                Ok((id, node))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        if !members.contains_key(&local_id) && group.active_learner(&roster, &local_id).is_none() {
            return Err(membership_changed());
        }
        Ok(Arc::new(Self {
            voter,
            group,
            local_id,
            members,
            client: Client::new()?,
            pending: Mutex::default(),
            pump: tokio::sync::Mutex::default(),
            replication: replication_rpc::Exchange::default(),
        }))
    }

    pub fn link(self: &Arc<Self>, target: String) -> ElectionLink<V> {
        ElectionLink {
            relay: self.clone(),
            target,
        }
    }

    pub(in crate::access) fn members(&self) -> &BTreeMap<String, QuorumNode> {
        &self.members
    }

    /// Serve vote and replication RPCs for a provisioned, committed workspace group.
    pub async fn run<C, S>(
        &self,
        raft: &Raft<C, StateMachine<C, S>>,
        stop: &CancellationToken,
    ) -> io::Result<()>
    where
        C: RaftTypeConfig<
                NodeId = String,
                Node = QuorumNode,
                LeaderId = LeaderId,
                Vote = Vote,
                Membership = Membership,
            >,
        V: crate::quorum::replication::ReplicationPeer,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        if raft.node_id() != &self.local_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Raft node identity does not match the quorum voter",
            ));
        }
        let _pump = self.pump.try_lock().map_err(|_| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Quorum election receiver is already running",
            )
        })?;
        let identity = raft
            .with_state_machine(|state| Box::pin(std::future::ready(state.identity().clone())))
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        if identity.network_id != self.group.network_id
            || identity.workspace_id != self.group.workspace_id
            || identity.server_id != self.local_id
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Raft storage belongs to a different workspace voter",
            ));
        }
        self.check_membership(raft).await?;
        tokio::try_join!(
            self.run_votes(raft, stop),
            self.replication.run(self, raft, stop),
        )?;
        Ok(())
    }

    async fn run_votes<C, S>(
        &self,
        raft: &Raft<C, StateMachine<C, S>>,
        stop: &CancellationToken,
    ) -> io::Result<()>
    where
        C: RaftTypeConfig<
                NodeId = String,
                Node = QuorumNode,
                LeaderId = LeaderId,
                Vote = Vote,
                Membership = Membership,
            >,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        let mut ticks = tokio::time::interval(POLL_INTERVAL);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut receipts = Vec::new();
        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                _ = ticks.tick() => {},
            }
            self.check_active()?;
            let cycle = async {
                let batch = self.client.poll(self, &self.group, &receipts).await?;
                self.check_membership(raft).await?;
                let mut requests = Vec::new();
                let mut acknowledged = Vec::new();
                for received in batch {
                    let packet = received.packet;
                    if let Election::Reply {
                        request_id,
                        response,
                    } = packet.election
                    {
                        self.complete(&request_id, &packet.sender_id, response)?;
                        acknowledged.extend(received.receipts);
                    } else {
                        requests.push(Received {
                            packet,
                            receipts: received.receipts,
                        });
                    }
                }
                let handled = stream::iter(requests)
                    .map(|request| async { self.answer(raft, request).await })
                    .buffer_unordered(4)
                    .collect::<Vec<_>>()
                    .await;
                for reply in handled {
                    acknowledged.extend(reply?);
                }
                Ok::<_, io::Error>(acknowledged)
            };
            match tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                result = cycle => result,
            } {
                Ok(next) => receipts = next,
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
                Err(error) => return Err(error),
            }
        }
    }

    async fn answer<C, S>(
        &self,
        raft: &Raft<C, StateMachine<C, S>>,
        received: Received,
    ) -> io::Result<Vec<Receipt>>
    where
        C: RaftTypeConfig<
                NodeId = String,
                Node = QuorumNode,
                LeaderId = LeaderId,
                Vote = Vote,
                Membership = Membership,
            >,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        self.check_active()?;
        let packet = received.packet;
        if packet.expires_at_ms <= now() {
            return Ok(Vec::new());
        }
        if self.group.workspace_id.is_none() || self.group.workspace_raft() {
            let local = self.local_id.clone();
            let sender = packet.sender_id.clone();
            let eligible = raft
                .with_raft_state(move |state| {
                    let effective: BTreeSet<_> =
                        state.membership_state.effective().voter_ids().collect();
                    effective.contains(&local) && effective.contains(&sender)
                })
                .await
                .map_err(io::Error::other)?;
            if !eligible {
                return Ok(received.receipts);
            }
        }
        let response = match packet.election {
            Election::Vote { request } => raft.vote(convert_request(request)).await,
            Election::PreVote { request } => raft.pre_vote(convert_request(request)).await,
            Election::Reply { .. } => return Ok(Vec::new()),
        }
        .map_err(|error| io::Error::other(error.to_string()))?;
        if packet.expires_at_ms <= now() {
            return Ok(Vec::new());
        }
        let reply = Packet {
            group: self.group.clone(),
            id: nonce()?,
            sender_id: self.local_id.clone(),
            recipient_id: packet.sender_id,
            expires_at_ms: packet.expires_at_ms,
            election: Election::Reply {
                request_id: packet.id,
                response: convert_response(response),
            },
        };
        match self.client.submit(self, reply).await {
            Ok(_) => Ok(received.receipts),
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionRefused
                    || packet.expires_at_ms <= now() =>
            {
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    async fn check_membership<C, S>(&self, raft: &Raft<C, StateMachine<C, S>>) -> io::Result<()>
    where
        C: RaftTypeConfig<
                NodeId = String,
                Node = QuorumNode,
                LeaderId = LeaderId,
                Vote = Vote,
                Membership = Membership,
            >,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        let (_, roster, _) = self.quorum_view(&self.group)?;
        let members = self.members.clone();
        let group = self.group.clone();
        let matches = raft
            .with_raft_state(move |state| {
                let committed = state.membership_state.committed();
                let effective = state.membership_state.effective();
                committed.log_id().is_some()
                    && (group.workspace_id.is_none()
                        || group.workspace_raft()
                        || committed == effective)
                    && [committed, effective].iter().all(|membership| {
                        allowed_membership(&members, &roster, membership.membership(), &group)
                    })
            })
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !matches {
            return Err(membership_changed());
        }
        Ok(())
    }

    fn complete(
        &self,
        id: &str,
        sender: &str,
        response: VoteResponse<VoteConfig>,
    ) -> io::Result<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Quorum request table is unavailable"))?;
        if pending
            .get(id)
            .is_some_and(|request| request.target == sender)
            && let Some(request) = pending.remove(id)
        {
            let _ = request.response.send(response);
        }
        Ok(())
    }

    fn check_active(&self) -> io::Result<()> {
        self.quorum_view(&self.group).map(|_| ())
    }
}

fn allowed_membership(
    genesis: &BTreeMap<String, QuorumNode>,
    roster: &ServerRoster,
    membership: &Membership,
    group: &QuorumGroup,
) -> bool {
    if group.workspace_raft() {
        let config = membership.get_joint_config().as_slice();
        return (1..=2).contains(&config.len())
            && config.iter().all(|voters| !voters.is_empty())
            && config
                .iter()
                .flatten()
                .all(|id| membership.get_node(id).is_some())
            && membership.nodes().all(|(id, node)| {
                genesis.get(id) == Some(node)
                    || group.active_learner(roster, id).as_ref() == Some(node)
            });
    }
    let directory = group.workspace_id.is_none();
    let initial: BTreeSet<_> = genesis.keys().cloned().collect();
    let mut groups = std::iter::once(initial).chain(
        roster
            .directory_voter_history
            .iter()
            .map(|commit| &commit.voters)
            .chain(roster.directory_voter_change.iter())
            .filter(|_| directory)
            .map(|config| config.server_ids.iter().cloned().collect()),
    );
    let mut previous = None;
    let allowed_sets = groups.any(|next| {
        let matches = match membership.get_joint_config().as_slice() {
            [voters] => voters == &next,
            [old, new] => previous.as_ref() == Some(old) && new == &next,
            _ => false,
        };
        previous = Some(next);
        matches
    });
    allowed_sets
        && genesis
            .iter()
            .all(|(id, node)| membership.get_node(id) == Some(node))
        && membership
            .get_joint_config()
            .iter()
            .flatten()
            .all(|id| membership.get_node(id).is_some())
        && membership.nodes().all(|(id, node)| {
            genesis.get(id).or_else(|| {
                if directory {
                    roster.directory_learners.get(id)
                } else {
                    None
                }
            }) == Some(node)
        })
}
impl<V: Voter + Send> Voter for ElectionRelay<V> {
    fn quorum_view(&self, group: &QuorumGroup) -> io::Result<(String, ServerRoster, QuorumVoters)> {
        if group != &self.group {
            return Err(membership_changed());
        }
        let (id, roster, voters) = self.voter.quorum_view(group)?;
        if id != self.local_id
            || (!self.members.contains_key(&id) && group.active_learner(&roster, &id).is_none())
            || voters.server_ids.len() != self.members.len()
            || voters.server_ids.iter().any(|id| {
                self.members.get(id).is_none_or(|node| {
                    roster.quorum_keys.get(id) != Some(&node.signing_key)
                        || roster.quorum_agreement_keys.get(id) != Some(&node.agreement_key)
                })
            })
        {
            return Err(membership_changed());
        }
        Ok((id, roster, voters))
    }

    fn sign_quorum(&self, key: &[u8; 32], bytes: &[u8]) -> io::Result<DirectoryAttestation> {
        self.voter.sign_quorum(key, bytes)
    }
}

fn membership_changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Quorum voter identities do not match committed workspace membership",
    )
}

impl<V: Voter + Send> ElectionLink<V> {
    async fn exchange(
        &self,
        election: Election,
        ttl: Duration,
    ) -> io::Result<VoteResponse<VoteConfig>> {
        let ttl = ttl.min(Duration::from_millis(MESSAGE_TTL_MS));
        tokio::time::timeout(ttl, async {
            let relay = &self.relay;
            relay.check_active()?;
            let id = nonce()?;
            let (response, receive) = oneshot::channel();
            {
                let mut pending = relay
                    .pending
                    .lock()
                    .map_err(|_| io::Error::other("Quorum request table is unavailable"))?;
                if pending.len() >= MAX_IN_FLIGHT || pending.contains_key(&id) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Quorum request table is full",
                    ));
                }
                pending.insert(
                    id.clone(),
                    Pending {
                        target: self.target.clone(),
                        response,
                    },
                );
            }
            let _pending = PendingRequest {
                id: id.clone(),
                requests: &relay.pending,
            };
            let packet = Packet {
                group: relay.group.clone(),
                id,
                sender_id: relay.local_id.clone(),
                recipient_id: self.target.clone(),
                expires_at_ms: now().saturating_add(ttl.as_millis() as u64),
                election,
            };
            relay.client.submit(relay.as_ref(), packet).await?;
            let response = receive.await.map_err(io::Error::other)?;
            relay.check_active()?;
            Ok(response)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Quorum vote request expired"))?
    }
}

impl<V: Voter + Send> ElectionLink<V> {
    pub async fn vote<C>(
        &self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>>
    where
        C: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
    {
        self.exchange(
            Election::Vote {
                request: convert_request(rpc),
            },
            option.soft_ttl(),
        )
        .await
        .map(convert_response)
        .map_err(|error| Unreachable::new(&error).into())
    }

    pub async fn pre_vote<C>(
        &self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>>
    where
        C: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
    {
        self.exchange(
            Election::PreVote {
                request: convert_request(rpc),
            },
            option.soft_ttl(),
        )
        .await
        .map(convert_response)
        .map_err(|error| Unreachable::new(&error).into())
    }
}

fn nonce() -> io::Result<String> {
    super::super::registry::random(16).map_err(|error| io::Error::other(error.1))
}

fn convert_request<From, To>(request: VoteRequest<From>) -> VoteRequest<To>
where
    From: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
    To: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
{
    VoteRequest {
        vote: request.vote,
        last_log_id: request.last_log_id,
        leadership_transfer_from: request.leadership_transfer_from,
    }
}

fn convert_response<From, To>(response: VoteResponse<From>) -> VoteResponse<To>
where
    From: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
    To: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
{
    VoteResponse {
        vote: response.vote,
        vote_granted: response.vote_granted,
        last_log_id: response.last_log_id,
    }
}
