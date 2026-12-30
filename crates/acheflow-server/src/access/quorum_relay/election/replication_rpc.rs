//! OpenRaft RPCs over the encrypted workspace mailbox.
use super::*;
use crate::quorum::{
    GroupIdentity, MAX_CHECKPOINT_BYTES,
    replication::{Header, MAX_REPLICATION_BYTES, ReplicationKind, ReplicationPeer, SealedFrame},
};
use openraft::entry::RaftEntry;
use openraft::errors::{ReplicationClosed, StreamingError};
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, StreamAppendError, TransferLeaderRequest,
    TransferLeaderResponse,
};
use openraft::type_config::alias::{LogIdOf, SnapshotOf, VoteOf};
use openraft::vote::RaftLeaderId;
use openraft::{RaftNetworkFactory, RaftNetworkV2};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Cursor;

const CHUNK_VERSION: u8 = 1;
const CHUNK_HEADER: usize = 25;
const CHUNK_BYTES: usize = MAX_REPLICATION_BYTES - CHUNK_HEADER;
const MAX_RPC_BYTES: usize = 4 + MAX_CHECKPOINT_BYTES + MAX_REPLICATION_BYTES;
const MAX_ASSEMBLIES: usize = 16;
const MAX_CACHED_REPLIES: usize = 128;
type AppendReply<C> = Result<Option<LogIdOf<C>>, StreamAppendError<C>>;

#[derive(Default)]
pub(super) struct Exchange {
    pending: Mutex<BTreeMap<String, PendingReply>>,
}

struct PendingReply {
    target: String,
    kind: ReplicationKind,
    result: oneshot::Sender<Reply>,
}

struct InFlight<'a> {
    exchange: &'a Exchange,
    id: String,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.exchange.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    request_id: String,
    reply: Reply,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reply {
    Continue(usize),
    Complete(serde_json::Value),
    Rejected,
}

struct PartialRpc {
    len: usize,
    bytes: Vec<u8>,
    expires: u64,
}

#[derive(Default)]
struct Inbox {
    partial: HashMap<(String, ReplicationKind, [u8; 16]), PartialRpc>,
    replies: VecDeque<CachedReply>,
}

struct CachedReply {
    request: Header,
    digest: [u8; 32],
    frame: SealedFrame,
}

enum Assembly {
    Partial(usize),
    Complete(Vec<u8>),
}

struct Chunk<'a> {
    transfer: [u8; 16],
    offset: usize,
    total: usize,
    data: &'a [u8],
}

impl<'a> Chunk<'a> {
    fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (version, header) = bytes.get(..CHUNK_HEADER)?.split_first()?;
        if *version != CHUNK_VERSION {
            return None;
        }
        let offset = u32::from_be_bytes(header[16..20].try_into().ok()?) as usize;
        let total = u32::from_be_bytes(header[20..24].try_into().ok()?) as usize;
        let data = &bytes[CHUNK_HEADER..];
        if data.is_empty()
            || data.len() > CHUNK_BYTES
            || total > MAX_RPC_BYTES
            || offset.checked_add(data.len())? > total
        {
            return None;
        }
        Some(Self {
            transfer: header[..16].try_into().ok()?,
            offset,
            total,
            data,
        })
    }

    fn encode(transfer: &[u8; 16], offset: usize, total: usize, bytes: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(CHUNK_HEADER + bytes.len());
        frame.push(CHUNK_VERSION);
        frame.extend_from_slice(transfer);
        frame.extend_from_slice(&(offset as u32).to_be_bytes());
        frame.extend_from_slice(&(total as u32).to_be_bytes());
        frame.extend_from_slice(bytes);
        frame
    }
}

impl Inbox {
    fn assemble(&mut self, header: &Header, data: &[u8]) -> Option<Assembly> {
        let chunk = Chunk::decode(data)?;
        if chunk.offset == 0 && chunk.total == chunk.data.len() {
            return Some(Assembly::Complete(chunk.data.to_vec()));
        }
        let key = (header.sender_id.clone(), header.kind, chunk.transfer);
        let buffered: usize = self.partial.values().map(|rpc| rpc.bytes.len()).sum();
        if buffered + chunk.data.len() > MAX_RPC_BYTES {
            return None;
        }
        if !self.partial.contains_key(&key) {
            if chunk.offset != 0 || self.partial.len() >= MAX_ASSEMBLIES {
                return None;
            }
            self.partial.insert(
                key.clone(),
                PartialRpc {
                    len: chunk.total,
                    bytes: Vec::new(),
                    expires: header.expires_at_ms,
                },
            );
        }
        let partial = self.partial.get_mut(&key)?;
        if partial.len != chunk.total || partial.bytes.len() != chunk.offset {
            return None;
        }
        partial.bytes.extend_from_slice(chunk.data);
        partial.expires = header.expires_at_ms;
        if partial.bytes.len() == partial.len {
            Some(Assembly::Complete(self.partial.remove(&key)?.bytes))
        } else {
            Some(Assembly::Partial(partial.bytes.len()))
        }
    }
}

impl<V: Voter + ReplicationPeer + Send> ReplicationPeer for ElectionRelay<V> {
    fn seal_frame(&self, header: Header, data: &[u8]) -> io::Result<SealedFrame> {
        self.quorum_view(&header.group)?;
        self.voter.seal_frame(header, data)
    }

    fn open_frame(&self, group: &QuorumGroup, frame: &SealedFrame) -> io::Result<Vec<u8>> {
        self.quorum_view(group)?;
        self.voter.open_frame(group, frame)
    }
}

impl Exchange {
    pub(super) async fn run<C, S, V>(
        &self,
        relay: &ElectionRelay<V>,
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
        V: Voter + ReplicationPeer + Send,
        SnapshotMetaOf<C>: Serialize + DeserializeOwned,
    {
        let mut inbox = Inbox::default();
        let mut receipts = Vec::new();
        let mut ticks = tokio::time::interval(POLL_INTERVAL);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                _ = ticks.tick() => {}
            }
            let cycle = async {
                let batch = relay
                    .client
                    .poll_replication(relay, &relay.group, &receipts)
                    .await?;
                relay.check_membership(raft).await?;
                let time = now();
                inbox.partial.retain(|_, rpc| rpc.expires > time);
                inbox
                    .replies
                    .retain(|reply| reply.frame.header.expires_at_ms > time);
                let mut next = Vec::new();
                // Resolve responses before processing requests that may require disk I/O.
                let mut requests = Vec::new();
                for frame in batch {
                    match frame.header.kind {
                        ReplicationKind::AppendReply
                        | ReplicationKind::SnapshotReply
                        | ReplicationKind::TransferLeaderReply => {
                            self.complete(&frame)?;
                            next.extend(frame.receipts);
                        }
                        _ => requests.push(frame),
                    }
                }
                for frame in requests {
                    relay.check_active()?;
                    if frame.header.expires_at_ms > now()
                        && answer(relay, raft, &mut inbox, &frame).await?
                    {
                        next.extend(frame.receipts);
                    }
                }
                Ok::<_, io::Error>(next)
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

    fn complete(&self, frame: &ReceivedFrame) -> io::Result<()> {
        let Ok(response) = serde_json::from_slice::<Response>(&frame.data) else {
            return Ok(());
        };
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Replication request table unavailable"))?;
        if pending.get(&response.request_id).is_some_and(|request| {
            request.target == frame.header.sender_id && request.kind == frame.header.kind
        }) && let Some(request) = pending.remove(&response.request_id)
        {
            let _ = request.result.send(response.reply);
        }
        Ok(())
    }

    async fn chunk<V: Voter + ReplicationPeer + Send>(
        &self,
        relay: &ElectionRelay<V>,
        target: &str,
        kind: ReplicationKind,
        bytes: &[u8],
    ) -> io::Result<Reply> {
        let id = nonce()?;
        let (result, receive) = oneshot::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| io::Error::other("Replication request table unavailable"))?;
            if pending.len() >= MAX_IN_FLIGHT || pending.contains_key(&id) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Replication request table is full",
                ));
            }
            pending.insert(
                id.clone(),
                PendingReply {
                    target: target.into(),
                    kind: reply_kind(kind),
                    result,
                },
            );
        }
        let _request = InFlight {
            exchange: self,
            id: id.clone(),
        };
        let frame = relay.seal_frame(
            Header {
                group: relay.group.clone(),
                id,
                sender_id: relay.local_id.clone(),
                recipient_id: target.into(),
                kind,
                expires_at_ms: now().saturating_add(MESSAGE_TTL_MS),
            },
            bytes,
        )?;
        tokio::time::timeout(Duration::from_millis(MESSAGE_TTL_MS), async {
            relay.client.submit_replication(relay, &frame).await?;
            let reply = receive.await.map_err(io::Error::other)?;
            relay.check_active()?;
            Ok(reply)
        })
        .await
        .map_err(io::Error::other)?
    }
}

fn reply_kind(kind: ReplicationKind) -> ReplicationKind {
    match kind {
        ReplicationKind::AppendEntries | ReplicationKind::AppendReply => {
            ReplicationKind::AppendReply
        }
        ReplicationKind::SnapshotChunk | ReplicationKind::SnapshotReply => {
            ReplicationKind::SnapshotReply
        }
        ReplicationKind::TransferLeader | ReplicationKind::TransferLeaderReply => {
            ReplicationKind::TransferLeaderReply
        }
    }
}

async fn answer<C, S, V>(
    relay: &ElectionRelay<V>,
    raft: &Raft<C, StateMachine<C, S>>,
    inbox: &mut Inbox,
    request: &ReceivedFrame,
) -> io::Result<bool>
where
    C: RaftTypeConfig<
            NodeId = String,
            Node = QuorumNode,
            LeaderId = LeaderId,
            Vote = Vote,
            Membership = Membership,
        >,
    S: ReplicatedState<C>,
    V: Voter + ReplicationPeer + Send,
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    let header = &request.header;
    let digest = openssl::sha::sha256(&request.data);
    let cached = inbox
        .replies
        .iter()
        .find(|reply| reply.request.sender_id == header.sender_id && reply.request.id == header.id);
    let frame = if let Some(reply) = cached {
        if reply.request != *header || reply.digest != digest {
            return Ok(false);
        }
        reply.frame.clone()
    } else {
        let reply = match inbox.assemble(header, &request.data) {
            Some(Assembly::Complete(payload)) => apply_rpc(relay, raft, header, payload)
                .await
                .unwrap_or(Reply::Rejected),
            Some(Assembly::Partial(offset)) => Reply::Continue(offset),
            None => Reply::Rejected,
        };
        if header.expires_at_ms <= now() {
            return Ok(false);
        }
        let bytes = serde_json::to_vec(&Response {
            request_id: header.id.clone(),
            reply,
        })?;
        let frame = relay.seal_frame(
            Header {
                group: relay.group.clone(),
                id: nonce()?,
                sender_id: relay.local_id.clone(),
                recipient_id: header.sender_id.clone(),
                kind: reply_kind(header.kind),
                expires_at_ms: header.expires_at_ms,
            },
            &bytes,
        )?;
        if inbox.replies.len() == MAX_CACHED_REPLIES {
            inbox.replies.pop_front();
        }
        inbox.replies.push_back(CachedReply {
            request: header.clone(),
            digest,
            frame: frame.clone(),
        });
        frame
    };
    match relay.client.submit_replication(relay, &frame).await {
        Ok(_) => Ok(true),
        Err(error)
            if error.kind() == io::ErrorKind::ConnectionRefused
                || header.expires_at_ms <= now() =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

async fn apply_rpc<C, S, V>(
    relay: &ElectionRelay<V>,
    raft: &Raft<C, StateMachine<C, S>>,
    header: &Header,
    bytes: Vec<u8>,
) -> Option<Reply>
where
    C: RaftTypeConfig<
            NodeId = String,
            Node = QuorumNode,
            LeaderId = LeaderId,
            Vote = Vote,
            Membership = Membership,
        >,
    S: ReplicatedState<C>,
    V: Voter + ReplicationPeer + Send,
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    let leader =
        |vote: &Vote| vote.is_committed() && vote.leader_id().node_id() == &header.sender_id;
    let (_, roster, _) = relay.quorum_view(&header.group).ok()?;
    if header.group.workspace_raft() {
        // Registered network members can receive workspace replication as
        // learners. Only the locally known Raft electorate can send it.
        let sender = header.sender_id.clone();
        let eligible = raft
            .with_raft_state(move |state| {
                state
                    .membership_state
                    .effective()
                    .voter_ids()
                    .any(|id| id == sender)
            })
            .await
            .ok()?;
        if !eligible {
            return None;
        }
    }
    if let Some(committed) = header.group.committed(&roster) {
        let current_voter = committed.server_ids.contains(&header.sender_id);
        let target = header
            .group
            .target(&roster)
            .map(|target| target.server_ids.iter().cloned().collect::<BTreeSet<_>>());
        let previous = roster
            .directory_voter_history
            .last()
            .map_or(0, |commit| commit.log_index);
        let sender = header.sender_id.clone();
        let allowed = raft
            .with_raft_state(move |state| {
                let membership = &state.membership_state;
                if current_voter {
                    return target.as_ref().is_none_or(|target| {
                        let local = membership.committed();
                        let superseded = local.get_joint_config().as_slice() == [target.clone()]
                            && local
                                .log_id()
                                .as_ref()
                                .is_some_and(|log| log.index() > previous);
                        target.contains(&sender) || !superseded
                    });
                }
                target.is_some_and(|target| target.contains(&sender))
                    && membership
                        .effective()
                        .log_id()
                        .as_ref()
                        .is_some_and(|log| log.index() > previous)
                    && membership.effective().voter_ids().any(|id| id == sender)
            })
            .await
            .ok()?;
        if !allowed {
            return None;
        }
    }
    let same_members = |membership: &Membership| {
        allowed_membership(&relay.members, &roster, membership, &header.group)
    };
    let reply = match header.kind {
        ReplicationKind::TransferLeader if header.group.workspace_raft() => {
            let rpc: TransferLeaderRequest<C> = serde_json::from_slice(&bytes).ok()?;
            if !leader(rpc.from_leader()) || rpc.to_node_id() == &header.sender_id {
                return None;
            }
            let target = rpc.to_node_id().clone();
            let local = relay.local_id.clone();
            let eligible = raft
                .with_raft_state(move |state| {
                    let effective: BTreeSet<_> =
                        state.membership_state.effective().voter_ids().collect();
                    effective.contains(&local) && effective.contains(&target)
                })
                .await
                .ok()?;
            if !eligible {
                return None;
            }
            serde_json::to_value(raft.handle_transfer_leader(rpc).await.ok()?).ok()?
        }
        ReplicationKind::AppendEntries => {
            let rpc: AppendEntriesRequest<C> = serde_json::from_slice(&bytes).ok()?;
            if !leader(&rpc.vote)
                || rpc.entries.iter().any(|entry| {
                    entry
                        .get_membership()
                        .is_some_and(|membership| !same_members(&membership))
                })
            {
                return None;
            }
            let result: AppendReply<C> = raft.append_entries(rpc).await.ok()?.map_err(Into::into);
            serde_json::to_value(result).ok()?
        }
        ReplicationKind::SnapshotChunk => {
            let meta_len = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
            if meta_len > MAX_REPLICATION_BYTES {
                return None;
            }
            let (vote, meta): (VoteOf<C>, SnapshotMetaOf<C>) =
                serde_json::from_slice(bytes.get(4..4 + meta_len)?).ok()?;
            let data = bytes.get(4 + meta_len..)?;
            if !leader(&vote)
                || meta.last_membership.log_id().is_none()
                || !same_members(meta.last_membership.membership())
                || data.is_empty()
                || data.len() > MAX_CHECKPOINT_BYTES
            {
                return None;
            }
            let data = data.to_vec();
            let identity = GroupIdentity {
                network_id: relay.group.network_id.clone(),
                workspace_id: relay.group.workspace_id.clone(),
                server_id: relay.local_id.clone(),
            };
            let snapshot = tokio::task::spawn_blocking(move || {
                StateMachine::<C, S>::validate_snapshot(&identity, &meta, &data)?;
                Ok::<_, io::Error>(SnapshotOf::<C, _> {
                    meta,
                    snapshot: Cursor::new(data),
                })
            })
            .await
            .ok()?
            .ok()?;
            relay.check_active().ok()?;
            serde_json::to_value(raft.install_full_snapshot(vote, snapshot).await.ok()?).ok()?
        }
        _ => return None,
    };
    Some(Reply::Complete(reply))
}

impl<V: Voter + ReplicationPeer + Send> ElectionLink<V> {
    async fn replicate<T: DeserializeOwned>(
        &self,
        kind: ReplicationKind,
        bytes: Vec<u8>,
        ttl: Duration,
    ) -> io::Result<T> {
        if bytes.is_empty() || bytes.len() > MAX_RPC_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Replication RPC is too large",
            ));
        }
        let mut transfer = [0; 16];
        openssl::rand::rand_bytes(&mut transfer).map_err(io::Error::other)?;
        tokio::time::timeout(ttl, async {
            for (index, data) in bytes.chunks(CHUNK_BYTES).enumerate() {
                let offset = index * CHUNK_BYTES;
                let end = offset + data.len();
                let request = Chunk::encode(&transfer, offset, bytes.len(), data);
                let reply = self
                    .relay
                    .replication
                    .chunk(&self.relay, &self.target, kind, &request)
                    .await?;
                match reply {
                    Reply::Continue(next) if next == end && end < bytes.len() => {}
                    Reply::Complete(value) if end == bytes.len() => {
                        return serde_json::from_value(value).map_err(io::Error::other);
                    }
                    _ => return Err(io::Error::other("Raft voter rejected the replication RPC")),
                }
            }
            Err(io::Error::other("Missing final replication reply"))
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// Creates OpenRaft links for a committed workspace's known voter identities.
pub struct RelayNetworkFactory<V: Voter>(pub Arc<ElectionRelay<V>>);

impl<C, V> RaftNetworkFactory<C> for RelayNetworkFactory<V>
where
    C: RaftTypeConfig<
            NodeId = String,
            Node = QuorumNode,
            LeaderId = LeaderId,
            Vote = Vote,
            Membership = Membership,
        >,
    V: Voter + ReplicationPeer + Send + 'static,
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    type Network = ElectionLink<V>;

    async fn new_client(&mut self, target: String, node: &QuorumNode) -> Self::Network {
        // An unknown or mismatched membership entry cannot be used for network IO.
        let known_learner = || {
            self.0
                .quorum_view(&self.0.group)
                .ok()
                .and_then(|(_, roster, _)| self.0.group.active_learner(&roster, &target))
                .as_ref()
                == Some(node)
        };
        let target = if self.0.members.get(&target) == Some(node) || known_learner() {
            target
        } else {
            String::new()
        };
        self.0.link(target)
    }
}

impl<C, V> RaftNetworkV2<C> for ElectionLink<V>
where
    C: RaftTypeConfig<
            NodeId = String,
            Node = QuorumNode,
            LeaderId = LeaderId,
            Vote = Vote,
            Membership = Membership,
        >,
    V: Voter + ReplicationPeer + Send + 'static,
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    type SnapshotData = Cursor<Vec<u8>>;

    async fn vote(
        &mut self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>> {
        ElectionLink::vote(self, rpc, option).await
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>> {
        ElectionLink::pre_vote(self, rpc, option).await
    }

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<C>,
        option: RPCOption,
    ) -> Result<AppendResult<C>, RPCError<C>> {
        let bytes = serde_json::to_vec(&rpc).map_err(|error| Unreachable::new(&error))?;
        let response: AppendReply<C> = self
            .replicate(ReplicationKind::AppendEntries, bytes, option.soft_ttl())
            .await
            .map_err(|error| Unreachable::new(&error))?;
        Ok(response.map_err(Into::into))
    }

    async fn transfer_leader(
        &mut self,
        rpc: TransferLeaderRequest<C>,
        option: RPCOption,
    ) -> Result<TransferLeaderResponse<C>, RPCError<C>> {
        let bytes = serde_json::to_vec(&rpc).map_err(|error| Unreachable::new(&error))?;
        self.replicate(ReplicationKind::TransferLeader, bytes, option.hard_ttl())
            .await
            .map_err(|error| Unreachable::new(&error).into())
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<C>,
        snapshot: SnapshotOf<C, Self::SnapshotData>,
        cancel: impl Future<Output = ReplicationClosed> + Send + 'static,
        option: RPCOption,
    ) -> Result<SnapshotResponse<C>, StreamingError<C>> {
        let meta =
            serde_json::to_vec(&(vote, snapshot.meta)).map_err(|error| Unreachable::new(&error))?;
        let data = snapshot.snapshot.into_inner();
        if meta.len() > MAX_REPLICATION_BYTES || data.len() > MAX_CHECKPOINT_BYTES {
            return Err(Unreachable::from_string("Raft snapshot exceeds transport limit").into());
        }
        let mut bytes = Vec::with_capacity(4 + meta.len() + data.len());
        bytes.extend_from_slice(&(meta.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&meta);
        bytes.extend_from_slice(&data);
        tokio::select! {
            biased;
            reason = cancel => Err(reason.into()),
            result = self.replicate(ReplicationKind::SnapshotChunk, bytes, option.soft_ttl()) => {
                result.map_err(|error| Unreachable::new(&error).into())
            }
        }
    }
}
