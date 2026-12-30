use super::{registry::server_membership::quorum_identity::verify_relay_signature, *};
use crate::quorum::relay::{
    Delivery, Election, MESSAGE_TTL_MS, Packet, Poll, QuorumGroup, RelayRequest, Signed, VoteConfig,
};
use acheflow_media_api::server_membership::{DirectoryAttestation, QuorumVoters, ServerRoster};
use axum::extract::DefaultBodyLimit;
use openraft::type_config::alias::LogIdOf;
use openraft::vote::RaftLeaderId;
use std::{collections::VecDeque, sync::Mutex};

mod client;
mod election;
mod replication;
pub use client::{Client, Receipt, Received, ReceivedFrame, Voter};
pub use election::{ElectionLink, ElectionRelay, RelayNetworkFactory};
pub(super) use replication::REPLICATION_PATH;

pub(super) const PATH: &str = "/api/server-membership/quorum-relay";
const LIFETIME_MS: u64 = MESSAGE_TTL_MS + 5_000;
const MAX_ROWS: usize = 512;
const MAX_PER_SENDER: usize = 24;
const POLL_LIMIT: usize = 8;

const MAX_REPLAY_RECORDS: usize = 4096;

pub(super) struct Mailbox<T>(Mutex<Queue<T>>);

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self(Mutex::new(Queue {
            packets: VecDeque::new(),
            acknowledged: VecDeque::new(),
        }))
    }
}

struct Queue<T> {
    packets: VecDeque<T>,
    acknowledged: VecDeque<Acknowledged>,
}

struct Acknowledged {
    id: String,
    group: QuorumGroup,
    recipient: String,
    expires: u64,
    proof: DirectoryAttestation,
}

struct Route<'a> {
    id: &'a str,
    group: &'a QuorumGroup,
    sender: &'a str,
    recipient: &'a str,
    expires: u64,
}

trait Queued: Clone {
    const MAX_ROWS: usize;
    const MAX_PER_SENDER: usize;
    const POLL_LIMIT: usize;
    fn route(&self) -> Route<'_>;
    fn proof(&self) -> &DirectoryAttestation;
    fn sender_key<'a>(&self, scope: &'a Scope) -> Option<&'a [u8; 32]> {
        scope.voter_key(self.route().group, self.route().sender)
    }
}

impl Queued for Signed<Packet> {
    const MAX_ROWS: usize = MAX_ROWS;
    const MAX_PER_SENDER: usize = MAX_PER_SENDER;
    const POLL_LIMIT: usize = POLL_LIMIT;

    fn route(&self) -> Route<'_> {
        let body = &self.body;
        Route {
            id: &body.id,
            group: &body.group,
            sender: &body.sender_id,
            recipient: &body.recipient_id,
            expires: body.expires_at_ms,
        }
    }

    fn proof(&self) -> &DirectoryAttestation {
        &self.proof
    }
}

struct Scope {
    roster: ServerRoster,
    voters: QuorumVoters,
}

impl Scope {
    fn load(access: &Access, group: &QuorumGroup) -> Result<Self, Error> {
        let (roster, voters) = access.registry.quorum_routing(group)?;
        Ok(Self { roster, voters })
    }

    fn voter_key(&self, group: &QuorumGroup, id: &str) -> Option<&[u8; 32]> {
        group
            .permits_voter(&self.roster, &self.voters, id)
            .then(|| self.roster.quorum_keys.get(id))
            .flatten()
    }

    fn replication_key(&self, group: &QuorumGroup, id: &str) -> Option<&[u8; 32]> {
        self.voter_key(group, id).or_else(|| {
            group.active_learner(&self.roster, id)?;
            self.roster.quorum_keys.get(id)
        })
    }

    fn anchor_key(&self, id: &str) -> Result<&[u8; 32], Error> {
        if !self.roster.anchors.contains_key(id) {
            return Err(Error(409, "This server is not a quorum anchor."));
        }
        self.roster.quorum_keys.get(id).ok_or_else(unavailable)
    }

    fn verify_packet(&self, packet: &Signed<Packet>, time: u64) -> Result<(), Error> {
        let body = &packet.body;
        let payload_valid = match &body.election {
            Election::Vote { request } | Election::PreVote { request } => {
                request.vote.leader_id().node_id() == &body.sender_id
                    && !request.vote.is_committed()
                    && valid_log(&request.last_log_id)
                    && request
                        .leadership_transfer_from
                        .as_ref()
                        .is_none_or(|vote| valid_id(vote.leader_id().node_id()))
            }
            Election::Reply {
                request_id,
                response,
            } => {
                let leader = response.vote.leader_id().node_id();
                valid_id(request_id)
                    && (leader.is_empty() || valid_id(leader))
                    && valid_log(&response.last_log_id)
            }
        };
        if !valid_id(&body.id)
            || !is_current(body.expires_at_ms, time)
            || body.recipient_id == body.sender_id
            || !payload_valid
        {
            return Err(invalid());
        }
        self.voter_key(&body.group, &body.recipient_id)
            .ok_or_else(forbidden)?;
        let key = self
            .voter_key(&body.group, &body.sender_id)
            .ok_or_else(forbidden)?;
        verify_relay_signature(
            key,
            &packet.proof,
            &body.signing_bytes().map_err(|_| invalid())?,
        )
    }

    fn verify_poll_signature(
        &self,
        poll: &Poll,
        proof: &DirectoryAttestation,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let key = self
            .voter_key(&poll.group, &poll.recipient_id)
            .ok_or_else(forbidden)?;
        verify_relay_signature(key, proof, bytes)
    }
}

fn validate_poll(poll: &Poll, anchor: &str, time: u64, limit: usize) -> Result<(), Error> {
    if poll.anchor_id != anchor
        || !valid_id(&poll.nonce)
        || !is_current(poll.expires_at_ms, time)
        || poll.received.len() > limit
        || !poll.received.iter().all(|id| valid_id(id))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(PATH, post(relay).layer(DefaultBodyLimit::max(8 * 1024)))
        .merge(replication::routes())
}

async fn relay(
    State(access): State<Arc<Access>>,
    Json(request): Json<RelayRequest>,
) -> Result<Response, Error> {
    let local = access.server_id();
    let time = now();
    match request {
        RelayRequest::Submit(packet) => {
            let scope = Scope::load(&access, &packet.body.group)?;
            scope.anchor_key(&local)?;
            scope.verify_packet(&packet, time)?;
            access.quorum_relay.submit(packet, time)?;
            Ok(StatusCode::ACCEPTED.into_response())
        }
        RelayRequest::Poll(poll) => {
            let scope = Scope::load(&access, &poll.body.group)?;
            let key = scope.anchor_key(&local)?;
            validate_poll(&poll.body, &local, time, POLL_LIMIT)?;
            scope.verify_poll_signature(
                &poll.body,
                &poll.proof,
                &poll.body.signing_bytes().map_err(|_| invalid())?,
            )?;
            let packets = access.quorum_relay.poll(&poll.body, &scope, time)?;
            let delivery = Delivery {
                group: poll.body.group,
                anchor_id: local,
                recipient_id: poll.body.recipient_id,
                nonce: poll.body.nonce,
                packets,
            };
            let proof = access
                .registry
                .sign_quorum_message(key, &delivery.signing_bytes().map_err(|_| unavailable())?)?;
            Ok(Json(Signed {
                body: delivery,
                proof,
            })
            .into_response())
        }
    }
}

impl<T> Mailbox<T> {
    fn submit(&self, packet: T, time: u64) -> Result<(), Error>
    where
        T: Queued,
    {
        let mut queue = self.0.lock().map_err(|_| unavailable())?;
        queue.prune(time);
        let body = packet.route();
        let prior = queue
            .packets
            .iter()
            .find_map(|prior| {
                let route = prior.route();
                (route.group == body.group
                    && route.recipient == body.recipient
                    && route.id == body.id)
                    .then(|| prior.proof())
            })
            .or_else(|| {
                queue.acknowledged.iter().find_map(|prior| {
                    (&prior.group == body.group
                        && prior.recipient == body.recipient
                        && prior.id == body.id)
                        .then_some(&prior.proof)
                })
            });
        if let Some(prior) = prior {
            return if prior == packet.proof() {
                Ok(())
            } else {
                Err(invalid())
            };
        }
        if queue.packets.len() >= T::MAX_ROWS
            || queue.packets.len() + queue.acknowledged.len() >= MAX_REPLAY_RECORDS
            || queue
                .packets
                .iter()
                .filter(|prior| prior.route().sender == body.sender)
                .count()
                >= T::MAX_PER_SENDER
        {
            return Err(Error(429, "Quorum relay queue is full."));
        }
        queue.packets.push_back(packet);
        Ok(())
    }

    fn poll(&self, poll: &Poll, scope: &Scope, time: u64) -> Result<Vec<T>, Error>
    where
        T: Queued,
    {
        let mut queue = self.0.lock().map_err(|_| unavailable())?;
        queue.prune(time);
        let Queue {
            packets,
            acknowledged,
        } = &mut *queue;
        let mut visible = Vec::new();
        packets.retain(|packet| {
            let body = packet.route();
            if body.group != &poll.group
                || body.recipient != poll.recipient_id
                || packet.sender_key(scope) != Some(&packet.proof().public_key)
            {
                return true;
            }
            if poll.received.iter().any(|id| id == body.id) {
                acknowledged.push_back(Acknowledged {
                    id: body.id.into(),
                    group: body.group.clone(),
                    recipient: body.recipient.into(),
                    expires: body.expires,
                    proof: packet.proof().clone(),
                });
                return false;
            }
            if visible.len() < T::POLL_LIMIT {
                visible.push(packet.clone());
            }
            true
        });
        Ok(visible)
    }
}

impl<T: Queued> Queue<T> {
    fn prune(&mut self, time: u64) {
        self.packets.retain(|packet| packet.route().expires > time);
        self.acknowledged.retain(|receipt| receipt.expires > time);
    }
}

fn is_current(expires: u64, now: u64) -> bool {
    now < expires && expires - now <= LIFETIME_MS
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_log(log: &Option<LogIdOf<VoteConfig>>) -> bool {
    log.as_ref()
        .is_none_or(|log| valid_id(log.leader_id.node_id()))
}

fn invalid() -> Error {
    Error(400, "Invalid quorum relay message.")
}

fn forbidden() -> Error {
    Error(403, "Server is not a registered voter for this workspace.")
}

fn unavailable() -> Error {
    Error(503, "Quorum relay is unavailable.")
}
