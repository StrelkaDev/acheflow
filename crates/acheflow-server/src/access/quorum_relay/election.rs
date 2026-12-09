//! The vote side of the OpenRaft network adapter. A caller supplies the Raft
//! node, its vetted group configuration and its lifetime.
use super::*;
use crate::quorum::{ReplicatedState, StateMachine};
use futures_util::{StreamExt, stream};
use openraft::errors::{RPCError, Unreachable};
use openraft::network::{NetVote, RPCOption};
use openraft::raft::{VoteRequest, VoteResponse};
use openraft::type_config::alias::SnapshotMetaOf;
use openraft::{Raft, RaftTypeConfig};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type LeaderId = <VoteConfig as RaftTypeConfig>::LeaderId;
type Vote = <VoteConfig as RaftTypeConfig>::Vote;
const MAX_IN_FLIGHT: usize = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The two halves of vote routing share one receive loop per workspace voter.
pub struct ElectionRelay<V: Voter> {
    voter: Arc<V>,
    group: WorkspaceGroup,
    local_id: String,
    client: Client,
    pending: Mutex<BTreeMap<String, Pending>>,
    pump: tokio::sync::Mutex<()>,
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

impl<V: Voter> ElectionRelay<V> {
    pub fn new(voter: Arc<V>, group: WorkspaceGroup) -> io::Result<Arc<Self>> {
        let (local_id, _, _) = voter.quorum_view(&group)?;
        Ok(Arc::new(Self {
            voter,
            group,
            local_id,
            client: Client::new()?,
            pending: Mutex::default(),
            pump: tokio::sync::Mutex::default(),
        }))
    }

    pub fn link(self: &Arc<Self>, target: String) -> ElectionLink<V> {
        ElectionLink {
            relay: self.clone(),
            target,
        }
    }

    /// Receive authenticated votes and hand them to OpenRaft. Mailbox receipt
    /// follows successfully queuing the Raft reply. Starting this loop does
    /// not enable automatic elections or replication.
    pub async fn run<C, S>(
        &self,
        raft: &Raft<C, StateMachine<C, S>>,
        stop: &CancellationToken,
    ) -> io::Result<()>
    where
        C: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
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
            || identity.workspace_id.as_deref() != Some(self.group.workspace_id.as_str())
            || identity.server_id != self.local_id
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Raft storage belongs to a different workspace voter",
            ));
        }
        self.check_membership(raft).await?;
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
                let batch = self
                    .client
                    .poll(self.voter.as_ref(), &self.group, &receipts)
                    .await?;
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
        C: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        self.check_active()?;
        let packet = received.packet;
        if packet.expires_at_ms <= now() {
            return Ok(Vec::new());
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
        match self.client.submit(self.voter.as_ref(), reply).await {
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
        C: RaftTypeConfig<NodeId = String, LeaderId = LeaderId, Vote = Vote>,
        S: ReplicatedState<C>,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        let (id, _, voters) = self.voter.quorum_view(&self.group)?;
        let configured: BTreeSet<_> = voters.server_ids.into_iter().collect();
        let matches = raft
            .with_raft_state(move |state| {
                let committed = state.membership_state.committed();
                committed.log_id().is_some()
                    && committed == state.membership_state.effective()
                    && committed.voter_ids().collect::<BTreeSet<_>>() == configured
            })
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !matches || id != self.local_id {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Committed Raft membership does not match the workspace voters",
            ));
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
        let (id, _, _) = self.voter.quorum_view(&self.group)?;
        if id != self.local_id {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Local workspace voter changed",
            ));
        }
        Ok(())
    }
}

impl<V: Voter> ElectionLink<V> {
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
            relay.client.submit(relay.voter.as_ref(), packet).await?;
            let response = receive.await.map_err(io::Error::other)?;
            relay.check_active()?;
            Ok(response)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Quorum vote request expired"))?
    }
}

impl<V: Voter + Send + 'static> NetVote<VoteConfig> for ElectionLink<V> {
    async fn vote(
        &mut self,
        rpc: VoteRequest<VoteConfig>,
        option: RPCOption,
    ) -> Result<VoteResponse<VoteConfig>, RPCError<VoteConfig>> {
        ElectionLink::vote(self, rpc, option).await
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<VoteConfig>,
        option: RPCOption,
    ) -> Result<VoteResponse<VoteConfig>, RPCError<VoteConfig>> {
        ElectionLink::pre_vote(self, rpc, option).await
    }
}

impl<V: Voter> ElectionLink<V> {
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
