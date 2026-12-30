use super::*;
use acheflow_media_api::server_membership::DirectoryAttestation;
use futures_util::{StreamExt, stream};
use std::{collections::BTreeMap, io, time::Duration};

mod encrypted;
pub use encrypted::ReceivedFrame;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);
const SUBMIT_DEADLINE: Duration = Duration::from_secs(4);
const POLL_DEADLINE: Duration = Duration::from_secs(4);
const REPLICATION_DEADLINE: Duration = Duration::from_secs(8);
const REPLICATION_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const DELIVERY_BYTES: usize = 32 * 1024;

/// The voting node's authenticated routes for a quorum group. Read them
/// again after IO to fence replies after a workspace or configuration change.
pub trait Voter: Sync {
    fn quorum_view(&self, group: &QuorumGroup) -> io::Result<(String, ServerRoster, QuorumVoters)>;
    fn sign_quorum(&self, public_key: &[u8; 32], bytes: &[u8]) -> io::Result<DirectoryAttestation>;
}

impl Voter for Access {
    fn quorum_view(&self, group: &QuorumGroup) -> io::Result<(String, ServerRoster, QuorumVoters)> {
        if group
            .workspace_id
            .as_deref()
            .is_some_and(|id| !self.host.owns(id))
        {
            return Err(scope_changed());
        }
        let (roster, voters) = self.registry.quorum_routing(group).map_err(to_io)?;
        Ok((self.server_id(), roster, voters))
    }

    fn sign_quorum(&self, public_key: &[u8; 32], bytes: &[u8]) -> io::Result<DirectoryAttestation> {
        self.registry
            .sign_quorum_message(public_key, bytes)
            .map_err(to_io)
    }
}

/// A mailbox receipt is passed back only after the local Raft instance accepts
/// the packet. One packet can have receipts from multiple anchors.
#[derive(Clone, Debug)]
pub struct Receipt {
    path: &'static str,
    group: QuorumGroup,
    anchor_id: String,
    anchor_url: String,
    anchor_key: [u8; 32],
    recipient_id: String,
    packet_id: String,
}

impl Receipt {
    fn matches_route(&self, scope: &Scope) -> bool {
        scope.has_route(&self.anchor_id, &self.anchor_url)
            && scope
                .anchor_key(&self.anchor_id)
                .is_ok_and(|key| key == &self.anchor_key)
    }
}

#[derive(Debug)]
pub struct Received {
    pub packet: Packet,
    pub receipts: Vec<Receipt>,
}

/// Outbound-only client for signed election traffic. It uses the system trust
/// store and the exact endpoints from the authenticated directory.
pub struct Client(reqwest::Client);

impl Client {
    pub fn new() -> io::Result<Self> {
        acheflow_client::access::client()
            .map(Self)
            .map_err(io::Error::other)
    }

    /// Queue the same signed packet at the first available configured anchor.
    /// A successful submit reports mailbox acceptance.
    pub async fn submit(&self, voter: &impl Voter, body: Packet) -> io::Result<String> {
        let (local, scope) = view(voter, &body.group)?;
        if body.sender_id != local {
            return Err(scope_changed());
        }
        let proof = voter.sign_quorum(
            scope
                .voter_key(&body.group, &local)
                .ok_or_else(scope_changed)?,
            &body.signing_bytes()?,
        )?;
        let packet = Signed { body, proof };
        let request = RelayRequest::Submit(packet.clone());
        self.upload(voter, &packet.body.group, &local, PATH, &request, |scope| {
            scope.verify_packet(&packet, now()).map_err(to_io)
        })
        .await
    }

    async fn upload(
        &self,
        voter: &impl Voter,
        group: &QuorumGroup,
        sender: &str,
        path: &'static str,
        request: &impl serde::Serialize,
        verify: impl Fn(&Scope) -> io::Result<()>,
    ) -> io::Result<String> {
        let (local, scope) = view(voter, group)?;
        if local != sender {
            return Err(scope_changed());
        }
        verify(&scope)?;
        let deadline = if path == super::REPLICATION_PATH {
            REPLICATION_DEADLINE
        } else {
            SUBMIT_DEADLINE
        };
        tokio::time::timeout(deadline, async {
            for (id, url) in &scope.roster.anchors {
                let (current_local, current) = view(voter, group)?;
                if current_local != local {
                    return Err(scope_changed());
                }
                verify(&current)?;
                if !current.has_route(id, url) {
                    continue;
                }
                if self
                    .post(url, path, request)
                    .await
                    .is_some_and(|response| response.status() == StatusCode::ACCEPTED)
                {
                    let (current_local, current) = view(voter, group)?;
                    if current_local != local || !current.has_route(id, url) {
                        return Err(scope_changed());
                    }
                    verify(&current)?;
                    return Ok(id.clone());
                }
            }
            Err(no_anchor())
        })
        .await
        .map_err(|_| no_anchor())?
    }

    /// Poll all available anchors. Verify each response against the signed
    /// poll it answers and deduplicate matching packets across mailboxes.
    pub async fn poll(
        &self,
        voter: &impl Voter,
        group: &QuorumGroup,
        receipts: &[Receipt],
    ) -> io::Result<Vec<Received>> {
        let (local, scope) = view(voter, group)?;
        let routes: Vec<_> = scope
            .roster
            .anchors
            .iter()
            .filter(|(id, url)| scope.has_route(id, url))
            .map(|(id, url)| (id.clone(), url.clone()))
            .collect();
        let polls = stream::iter(routes)
            .map(|(id, url)| async move {
                self.poll_anchor(voter, group, &id, &url, receipts)
                    .await
                    .map(|(poll, delivery)| (poll, url, delivery))
            })
            .buffer_unordered(4);
        futures_util::pin_mut!(polls);
        let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
        let mut replies = Vec::new();
        while let Ok(Some(outcome)) = tokio::time::timeout_at(deadline, polls.next()).await {
            replies.extend(outcome);
        }
        let (current_local, current) = view(voter, group)?;
        if current_local != local {
            return Err(scope_changed());
        }
        let time = now();
        let mut contacted = false;
        let mut packets = BTreeMap::<(String, String), (Signed<Packet>, Vec<Receipt>)>::new();
        for (poll, url, delivery) in replies {
            if !current.has_route(&poll.anchor_id, &url)
                || current.verify_delivery(&poll, &delivery, time).is_err()
            {
                continue;
            }
            contacted = true;
            for packet in delivery.body.packets {
                let receipt = Receipt {
                    path: PATH,
                    group: group.clone(),
                    anchor_id: poll.anchor_id.clone(),
                    anchor_url: url.to_owned(),
                    anchor_key: delivery.proof.public_key,
                    recipient_id: local.clone(),
                    packet_id: packet.body.id.clone(),
                };
                let key = (packet.body.sender_id.clone(), packet.body.id.clone());
                match packets.entry(key) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert((packet, vec![receipt]));
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry)
                        if entry.get().0.proof == packet.proof =>
                    {
                        entry.get_mut().1.push(receipt);
                    }
                    _ => {}
                }
            }
        }
        if !contacted {
            return Err(no_anchor());
        }
        Ok(packets
            .into_values()
            .map(|(signed, receipts)| Received {
                packet: signed.body,
                receipts,
            })
            .collect())
    }

    async fn poll_anchor(
        &self,
        voter: &impl Voter,
        group: &QuorumGroup,
        id: &str,
        url: &str,
        receipts: &[Receipt],
    ) -> Option<(Poll, Signed<Delivery>)> {
        let (poll, key) = prepare_poll(voter, group, id, url, receipts, PATH, POLL_LIMIT)?;
        let proof = voter.sign_quorum(&key, &poll.signing_bytes().ok()?).ok()?;
        let request = RelayRequest::Poll(Signed { body: poll, proof });
        let response = self.post(url, PATH, &request).await?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let delivery = server_membership::read_limited_reply(response, DELIVERY_BYTES)
            .await
            .ok()?;
        let RelayRequest::Poll(poll) = request else {
            return None;
        };
        Some((poll.body, delivery))
    }

    async fn post(
        &self,
        url: &str,
        path: &'static str,
        request: &impl serde::Serialize,
    ) -> Option<reqwest::Response> {
        self.0
            .post(format!("{url}{path}"))
            .timeout(if path == super::REPLICATION_PATH {
                REPLICATION_REQUEST_TIMEOUT
            } else {
                REQUEST_TIMEOUT
            })
            .header("x-acheflow-request", "1")
            .json(request)
            .send()
            .await
            .ok()
    }
}

fn prepare_poll(
    voter: &impl Voter,
    group: &QuorumGroup,
    id: &str,
    url: &str,
    receipts: &[Receipt],
    path: &'static str,
    limit: usize,
) -> Option<(Poll, [u8; 32])> {
    let (local, scope) = view(voter, group).ok()?;
    if !scope.has_route(id, url) {
        return None;
    }
    let received = receipts
        .iter()
        .filter(|receipt| {
            receipt.path == path
                && receipt.group == *group
                && receipt.anchor_id == id
                && receipt.recipient_id == local
                && receipt.matches_route(&scope)
        })
        .take(limit)
        .map(|receipt| receipt.packet_id.clone())
        .collect();
    let key = *if path == super::REPLICATION_PATH {
        scope.replication_key(group, &local)
    } else {
        scope.voter_key(group, &local)
    }?;
    Some((
        Poll {
            group: group.clone(),
            anchor_id: id.into(),
            recipient_id: local,
            nonce: super::super::registry::random(16).ok()?,
            expires_at_ms: now().saturating_add(MESSAGE_TTL_MS),
            received,
        },
        key,
    ))
}

impl Scope {
    fn has_route(&self, id: &str, url: &str) -> bool {
        self.anchor_key(id).is_ok()
            && self
                .roster
                .anchors
                .get(id)
                .is_some_and(|current| current == url)
    }

    fn verify_delivery(
        &self,
        poll: &Poll,
        delivery: &Signed<Delivery>,
        time: u64,
    ) -> Result<(), Error> {
        let body = &delivery.body;
        if body.group != poll.group
            || body.anchor_id != poll.anchor_id
            || body.recipient_id != poll.recipient_id
            || body.nonce != poll.nonce
            || body.packets.len() > POLL_LIMIT
            || !is_current(poll.expires_at_ms, time)
        {
            return Err(invalid());
        }
        verify_relay_signature(
            self.anchor_key(&body.anchor_id)?,
            &delivery.proof,
            &body.signing_bytes().map_err(|_| invalid())?,
        )?;
        for packet in &body.packets {
            if packet.body.group != body.group || packet.body.recipient_id != body.recipient_id {
                return Err(invalid());
            }
            self.verify_packet(packet, time)?;
        }
        Ok(())
    }
}

fn view(voter: &impl Voter, group: &QuorumGroup) -> io::Result<(String, Scope)> {
    let (local, roster, voters) = voter.quorum_view(group)?;
    let scope = Scope { roster, voters };
    if scope.roster.network_id() != group.network_id
        || scope.voters.revision != group.bootstrap_revision()
        || scope.replication_key(group, &local).is_none()
    {
        return Err(scope_changed());
    }
    Ok((local, scope))
}

fn scope_changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Local workspace or quorum configuration changed",
    )
}

fn no_anchor() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionRefused,
        "No quorum anchor responded",
    )
}

fn to_io(error: Error) -> io::Error {
    let kind = match error.status() {
        400 => io::ErrorKind::InvalidData,
        403 | 409 => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.1)
}
