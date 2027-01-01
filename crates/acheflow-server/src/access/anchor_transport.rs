use super::{server_membership::bearer, *};
use acheflow_media_api::{
    anchor::{
        CredentialsRequest, MemberClaims, MemberProof, PacketHeader, PollRequest, PollResponse,
        SealedPacket, TransportDirectory, TransportKeys,
    },
    server_membership::ServerRoster,
};
use axum::extract::DefaultBodyLimit;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::Duration,
};

pub(super) mod chat;
mod crypto;
pub(super) mod journal;
pub(super) mod media;
mod probes;
#[cfg(test)]
mod tests;
use crypto::Identity;

pub(super) const CREDENTIALS: &str = "/api/server-membership/anchor-credentials";
pub(super) const SUBMIT: &str = "/api/server-membership/anchor-submit";
pub(super) const POLL: &str = "/api/server-membership/anchor-poll";
const PROOF_MS: u64 = 20_000;
const CLOCK_SKEW_MS: u64 = 5_000;
const MAX_PAYLOAD: usize = 64 * 1024;
const PACKET_WIRE_BYTES: usize = 4 * MAX_PAYLOAD + 16 * 1024;
const MAX_PER_RECIPIENT: usize = 16;
const MAX_PENDING: usize = 128;
const MAX_RECEIPTS: usize = 512;
const POLL_LIMIT: usize = 4;
const DIRECTORY_BYTES: usize = 256 * 1024;
pub(super) const PROBES: &str = "/api/server-membership/anchor-probes";

pub(super) struct Transport {
    identity: Identity,
    directory: Mutex<BTreeMap<String, MemberProof>>,
    upstream: Mutex<Option<CachedDirectory>>,
    mailbox: Mutex<Mailbox>,
    received_probes: Mutex<VecDeque<PacketHeader>>,
    journal_cursor: std::sync::atomic::AtomicUsize,
    frames: Mutex<BTreeMap<String, media::Pending>>,
    checks: Arc<tokio::sync::Semaphore>,
    chat_reply: Mutex<BTreeMap<String, chat::PendingReply>>,
}

struct CachedDirectory {
    token: String,
    coordinator_id: String,
    issuer: [u8; 32],
    members: BTreeMap<String, MemberProof>,
}

#[derive(Default)]
struct Mailbox {
    packets: VecDeque<SealedPacket>,
    acknowledged: Vec<(PacketHeader, u64)>,
}

struct Trust {
    roster: ServerRoster,
    issuer: [u8; 32],
    members: BTreeMap<String, MemberProof>,
}

impl Trust {
    fn has_member(&self, id: &str) -> bool {
        id == self.roster.coordinator_id || self.roster.members.iter().any(|member| member.id == id)
    }

    fn confirms(&self, proof: &MemberProof, time: u64) -> bool {
        self.has_member(&proof.claims.server_id)
            && self
                .members
                .get(&proof.claims.server_id)
                .is_some_and(|known| {
                    known.claims.keys == proof.claims.keys
                        && known.claims.workspace_id == proof.claims.workspace_id
                        && known.claims.expires_at_ms > time
                })
    }
}

impl Transport {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            identity: Identity::new().map_err(|error| error.1.to_owned())?,
            directory: Mutex::default(),
            upstream: Mutex::default(),
            mailbox: Mutex::default(),
            received_probes: Mutex::default(),
            journal_cursor: Default::default(),
            frames: Mutex::default(),
            checks: Arc::new(tokio::sync::Semaphore::new(16)),
            chat_reply: Mutex::default(),
        })
    }

    fn trust(&self, access: &Access) -> Result<Trust, Error> {
        let local = access.server_id();
        let roster = access.registry.anchor_roster().ok_or_else(unavailable)?;
        if roster.coordinator_id == local {
            return Ok(Trust {
                roster,
                issuer: self.identity.keys.signing,
                members: self.directory.lock().map_err(|_| unavailable())?.clone(),
            });
        }
        let upstream = access.registry.upstream().ok_or_else(unavailable)?;
        if upstream.revoked || upstream.roster.as_ref() != Some(&roster) {
            return Err(unavailable());
        }
        let cached = self.upstream.lock().map_err(|_| unavailable())?;
        let cache = cached
            .as_ref()
            .filter(|cache| {
                cache.token == upstream.token && cache.coordinator_id == roster.coordinator_id
            })
            .ok_or_else(unavailable)?;
        Ok(Trust {
            roster,
            issuer: cache.issuer,
            members: cache.members.clone(),
        })
    }
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(
            CREDENTIALS,
            post(credentials).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            SUBMIT,
            post(submit).layer(DefaultBodyLimit::max(PACKET_WIRE_BYTES)),
        )
        .route(POLL, post(poll).layer(DefaultBodyLimit::max(8192)))
        .route(
            PROBES,
            get(probes::list_probes)
                .post(probes::send_probe)
                .layer(DefaultBodyLimit::max(4096)),
        )
}

async fn credentials(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(request): Json<CredentialsRequest>,
) -> Result<Json<TransportDirectory>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    let (server_id, roster) = access
        .registry
        .anchor_proof_context(token, request.workspace_id.as_deref())?;
    if roster.anchors.is_empty()
        && request
            .workspace_id
            .as_deref()
            .is_none_or(|workspace| access.registry.workspace_group(workspace).is_none())
    {
        return Err(unavailable());
    }
    let time = now();
    let transport = &access.anchor_transport;
    let mut directory = transport.directory.lock().map_err(|_| unavailable())?;
    directory.retain(|id, proof| {
        proof.claims.expires_at_ms > time
            && (id == &roster.coordinator_id
                || roster.members.iter().any(|member| &member.id == id))
    });
    let proof = transport.identity.issue(MemberClaims {
        network_id: roster.network_id().to_owned(),
        server_id: server_id.clone(),
        workspace_id: request.workspace_id,
        keys: request.keys,
        expires_at_ms: time.saturating_add(PROOF_MS),
    })?;
    directory.insert(server_id, proof);
    Ok(Json(TransportDirectory {
        issuer: transport.identity.keys.signing,
        members: directory.values().cloned().collect(),
    }))
}

async fn refresh(access: &Access) {
    let Some(roster) = access.registry.anchor_roster() else {
        return;
    };
    let local = access.server_id();
    let workspace_id = access
        .host
        .runtime
        .saved_project()
        .summary
        .map(|summary| summary.id);
    if roster.anchors.is_empty()
        && workspace_id
            .as_deref()
            .is_none_or(|workspace| access.registry.workspace_group(workspace).is_none())
    {
        return;
    }
    if roster.coordinator_id == local {
        let transport = &access.anchor_transport;
        let time = now();
        if let Ok(proof) = transport.identity.issue(MemberClaims {
            network_id: roster.network_id().to_owned(),
            server_id: local.clone(),
            workspace_id,
            keys: transport.identity.keys.clone(),
            expires_at_ms: time.saturating_add(PROOF_MS),
        }) && let Ok(mut directory) = transport.directory.lock()
        {
            directory.insert(local, proof);
        }
        return;
    }
    let Some(upstream) = access.registry.upstream().filter(|peer| !peer.revoked) else {
        return;
    };
    let request = CredentialsRequest {
        workspace_id,
        keys: access.anchor_transport.identity.keys.clone(),
    };
    let result = async {
        let response = access
            .membership_link
            .client
            .post(format!("{}{CREDENTIALS}", upstream.endpoint))
            .timeout(Duration::from_secs(3))
            .header("x-acheflow-request", "1")
            .bearer_auth(&upstream.token)
            .json(&request)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(unavailable());
        }
        super::server_membership::read_limited_reply::<TransportDirectory>(
            response,
            DIRECTORY_BYTES,
        )
        .await
    }
    .await;
    let Ok(result) = result else { return };
    let time = now();
    let members: BTreeMap<_, _> = result
        .members
        .into_iter()
        .filter(|proof| {
            crypto::verify_proof(&result.issuer, proof, roster.network_id(), time).is_ok()
        })
        .map(|proof| (proof.claims.server_id.clone(), proof))
        .collect();
    if !members.get(&access.server_id()).is_some_and(|proof| {
        proof.claims.keys == request.keys && proof.claims.workspace_id == request.workspace_id
    }) {
        return;
    }
    if let Ok(mut cache) = access.anchor_transport.upstream.lock() {
        *cache = Some(CachedDirectory {
            token: upstream.token,
            coordinator_id: roster.coordinator_id.clone(),
            issuer: result.issuer,
            members,
        });
    }
}

async fn submit(
    State(access): State<Arc<Access>>,
    Json(packet): Json<SealedPacket>,
) -> Result<StatusCode, Error> {
    submit_packet(&access, packet)?;
    Ok(StatusCode::ACCEPTED)
}

fn relay_trust(access: &Access) -> Result<Trust, Error> {
    let trust = access.anchor_transport.trust(access)?;
    let local = access.server_id();
    if trust.roster.anchors.contains_key(&local) || trust.roster.coordinator_id == local {
        Ok(trust)
    } else {
        Err(Error(403, "This server is not a relay for this network."))
    }
}

fn submit_packet(access: &Access, packet: SealedPacket) -> Result<(), Error> {
    let trust = relay_trust(access)?;
    let time = now();
    crypto::verify_packet(&trust.issuer, &packet, trust.roster.network_id(), time)?;
    if !trust.confirms(&packet.sender, time) || !trust.confirms(&packet.recipient, time) {
        return Err(Error(
            409,
            "Packet members are not active in that workspace.",
        ));
    }
    let mut mailbox = access
        .anchor_transport
        .mailbox
        .lock()
        .map_err(|_| unavailable())?;
    mailbox.submit(packet, time)
}

async fn poll(
    State(access): State<Arc<Access>>,
    Json(request): Json<PollRequest>,
) -> Result<Json<PollResponse>, Error> {
    poll_packets(&access, request).map(Json)
}

fn poll_packets(access: &Access, request: PollRequest) -> Result<PollResponse, Error> {
    let trust = relay_trust(access)?;
    let time = now();
    crypto::verify_poll(
        &trust.issuer,
        &request,
        trust.roster.network_id(),
        &access.server_id(),
        time,
    )?;
    if !trust.confirms(&request.member, time) {
        return Err(Error(409, "The recipient is not active in that workspace."));
    }
    let mut mailbox = access
        .anchor_transport
        .mailbox
        .lock()
        .map_err(|_| unavailable())?;
    Ok(PollResponse {
        packets: mailbox.poll(&request, &trust, time),
    })
}

impl Mailbox {
    fn prune(&mut self, time: u64) {
        self.packets
            .retain(|packet| packet.header.expires_at_ms > time);
        self.acknowledged.retain(|(_, expires)| *expires > time);
    }

    fn submit(&mut self, packet: SealedPacket, time: u64) -> Result<(), Error> {
        self.prune(time);
        let id = &packet.header.id;
        let scope = (&packet.header.network_id, &packet.header.recipient_id);
        let same_identity = |header: &PacketHeader| {
            header.id == *id && (&header.network_id, &header.recipient_id) == scope
        };
        if let Some(prior) = self
            .packets
            .iter()
            .find(|prior| same_identity(&prior.header))
        {
            return if prior.signature == packet.signature {
                Ok(())
            } else {
                Err(invalid())
            };
        }
        if self
            .acknowledged
            .iter()
            .any(|(header, _)| same_identity(header))
        {
            return Ok(());
        }
        if self.packets.len() >= MAX_PENDING
            || self
                .packets
                .iter()
                .filter(|prior| prior.header.sender_id == packet.header.sender_id)
                .count()
                >= MAX_PER_RECIPIENT
            || self.packets.len() + self.acknowledged.len() >= MAX_RECEIPTS
            || self
                .packets
                .iter()
                .filter(|prior| prior.header.recipient_id == packet.header.recipient_id)
                .count()
                >= MAX_PER_RECIPIENT
        {
            return Err(Error(429, "Anchor queue is full."));
        }
        self.packets.push_back(packet);
        Ok(())
    }

    fn poll(&mut self, request: &PollRequest, trust: &Trust, time: u64) -> Vec<SealedPacket> {
        self.prune(time);
        let recipient = &request.member.claims;
        let visible = |packet: &SealedPacket| {
            packet.header.network_id == recipient.network_id
                && packet.header.recipient_id == recipient.server_id
                && packet.recipient.claims.keys == recipient.keys
                && recipient.workspace_id.as_deref() == Some(&packet.header.workspace_id)
                && trust.confirms(&packet.sender, time)
                && trust.confirms(&packet.recipient, time)
        };
        let mut packets = Vec::new();
        self.packets.retain(|packet| {
            if visible(packet) {
                if request.acknowledged.contains(&packet.header.id) {
                    self.acknowledged
                        .push((packet.header.clone(), packet.header.expires_at_ms));
                    return false;
                }
                if packets.len() < POLL_LIMIT {
                    packets.push(packet.clone());
                }
            }
            true
        });
        packets
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RelayHop {
    server_id: String,
    /// Absent for the local coordinator's own mailbox.
    url: Option<String>,
}

fn configured_hops(roster: &ServerRoster) -> impl Iterator<Item = RelayHop> + '_ {
    roster.anchors.iter().map(|(id, url)| RelayHop {
        server_id: id.clone(),
        url: Some(url.clone()),
    })
}

fn coordinator_hop(access: &Access, roster: &ServerRoster) -> Option<RelayHop> {
    let url = if roster.coordinator_id == access.server_id() {
        None
    } else {
        Some(
            access
                .registry
                .upstream()
                .filter(|upstream| !upstream.revoked && upstream.roster.as_ref() == Some(roster))?
                .endpoint,
        )
    };
    Some(RelayHop {
        server_id: roster.coordinator_id.clone(),
        url,
    })
}

async fn submit_via(access: &Access, hop: RelayHop, packet: &SealedPacket) -> Option<String> {
    if !access.host.owns(&packet.header.workspace_id) {
        return None;
    }
    if let Some(url) = hop.url {
        let response = access
            .membership_link
            .client
            .post(format!("{url}{SUBMIT}"))
            .timeout(Duration::from_secs(2))
            .header("x-acheflow-request", "1")
            .json(packet)
            .send()
            .await
            .ok()?;
        (response.status() == StatusCode::ACCEPTED).then_some(hop.server_id)
    } else {
        submit_packet(access, packet.clone()).ok()?;
        Some(hop.server_id)
    }
}

async fn deliver(
    access: &Access,
    roster: &ServerRoster,
    packet: &SealedPacket,
) -> Result<String, Error> {
    use futures_util::{StreamExt, stream};
    let anchors = configured_hops(roster).collect::<Vec<_>>();
    let candidates = stream::iter(anchors.clone())
        .map(|hop| submit_via(access, hop, packet))
        .buffer_unordered(4);
    let primary = tokio::time::timeout(Duration::from_secs(4), async move {
        futures_util::pin_mut!(candidates);
        while let Some(candidate) = candidates.next().await {
            if candidate.is_some() {
                return candidate;
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    if let Some(anchor) = primary {
        return Ok(anchor);
    }
    let fallback = coordinator_hop(access, roster)
        .filter(|hop| !anchors.contains(hop))
        .ok_or_else(unavailable)?;
    submit_via(access, fallback, packet)
        .await
        .ok_or_else(unavailable)
}

fn valid_packet_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn invalid() -> Error {
    Error(400, "Invalid anchor packet or credential.")
}

fn unavailable() -> Error {
    Error(503, "Anchor transport is unavailable.")
}

pub(super) async fn sync(access: Arc<Access>, shutdown: crate::Shutdown) {
    let maintain = async {
        let mut ticks = tokio::time::interval(Duration::from_secs(4));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            refresh(&access).await;
        }
    };
    let receive = async {
        let mut ticks = tokio::time::interval(Duration::from_secs(2));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            probes::poll_inbox(&access).await;
        }
    };
    tokio::select! {
        _ = shutdown.cancelled() => (),
        _ = maintain => (),
        _ = receive => (),
        _ = journal::sync(&access), if !access.host.infrastructure_only => (),
    }
}
