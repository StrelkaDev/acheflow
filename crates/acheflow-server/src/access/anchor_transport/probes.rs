use super::*;

pub(super) const PROBE: &[u8] = b"acheflow-anchor-probe-v1";
const PROBES_LIMIT: usize = 64;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProbeTarget {
    server_id: String,
}

#[derive(serde::Serialize)]
pub(super) struct QueuedProbe {
    id: String,
    anchor_id: String,
}

pub(super) fn active_proof(access: &Access, trust: &Trust) -> Result<MemberProof, Error> {
    let workspace = access
        .host
        .runtime
        .saved_project()
        .summary
        .ok_or_else(unavailable)?;
    trust
        .members
        .get(&access.server_id())
        .filter(|proof| {
            proof.claims.keys == access.anchor_transport.identity.keys
                && proof.claims.workspace_id.as_deref() == Some(&workspace.id)
                && crypto::verify_proof(&trust.issuer, proof, trust.roster.network_id(), now())
                    .is_ok()
        })
        .cloned()
        .ok_or_else(unavailable)
}

pub(super) async fn send_probe(
    State(access): State<Arc<Access>>,
    Json(target): Json<ProbeTarget>,
) -> Result<Json<QueuedProbe>, Error> {
    let trust = access.anchor_transport.trust(&access)?;
    let sender = active_proof(&access, &trust)?;
    let recipient = trust
        .members
        .get(&target.server_id)
        .filter(|proof| {
            proof.claims.server_id != sender.claims.server_id
                && proof.claims.workspace_id == sender.claims.workspace_id
                && trust.confirms(proof, now())
        })
        .cloned()
        .ok_or(Error(409, "The recipient is not active in that workspace."))?;
    let packet = access
        .anchor_transport
        .identity
        .seal(sender, recipient, PROBE)?;
    let id = packet.header.id.clone();
    let anchor_id = deliver(&access, &trust.roster, &packet).await?;
    Ok(Json(QueuedProbe { id, anchor_id }))
}

pub(super) async fn list_probes(
    State(access): State<Arc<Access>>,
) -> Result<Json<Vec<PacketHeader>>, Error> {
    let trust = access.anchor_transport.trust(&access)?;
    let local = active_proof(&access, &trust)?;
    let received = access
        .anchor_transport
        .received_probes
        .lock()
        .map_err(|_| unavailable())?;
    Ok(Json(
        received
            .iter()
            .filter(|probe| {
                probe.network_id == local.claims.network_id
                    && local.claims.workspace_id.as_deref() == Some(&probe.workspace_id)
            })
            .cloned()
            .collect(),
    ))
}

pub(super) async fn poll_inbox(access: &Arc<Access>) {
    use futures_util::{StreamExt, stream};
    let Ok(trust) = access.anchor_transport.trust(access) else {
        return;
    };
    let Ok(local) = active_proof(access, &trust) else {
        return;
    };
    let hops = receive_hops(access, &trust.roster);
    stream::iter(hops)
        .for_each_concurrent(4, |hop| poll_hop(access, &trust, &local, hop))
        .await;
}

fn receive_hops(access: &Access, roster: &ServerRoster) -> Vec<RelayHop> {
    let fallback = coordinator_hop(access, roster);
    let mut hops = configured_hops(roster)
        .filter(|hop| {
            !fallback.as_ref().is_some_and(|fallback| {
                fallback == hop || (fallback.url.is_none() && fallback.server_id == hop.server_id)
            })
        })
        .collect::<Vec<_>>();
    hops.extend(fallback);
    hops
}

async fn request_poll(
    access: &Access,
    hop: &RelayHop,
    request: PollRequest,
) -> Result<PollResponse, Error> {
    let Some(url) = &hop.url else {
        return poll_packets(access, request);
    };
    let response = access
        .membership_link
        .client
        .post(format!("{url}{POLL}"))
        .timeout(Duration::from_secs(2))
        .header("x-acheflow-request", "1")
        .json(&request)
        .send()
        .await
        .map_err(|_| unavailable())?;
    if !response.status().is_success() {
        return Err(unavailable());
    }
    super::server_membership::read_limited_reply(response, POLL_LIMIT * PACKET_WIRE_BYTES).await
}

async fn poll_hop(access: &Arc<Access>, trust: &Trust, local: &MemberProof, hop: RelayHop) {
    let transport = &access.anchor_transport;
    let Ok(poll) = transport
        .identity
        .poll(hop.server_id.clone(), local.clone(), Vec::new())
    else {
        return;
    };
    let Ok(response) = request_poll(access, &hop, poll).await else {
        return;
    };
    let Ok(fresh_trust) = transport.trust(access) else {
        return;
    };
    if fresh_trust.issuer != trust.issuer
        || fresh_trust.roster.coordinator_id != trust.roster.coordinator_id
        || fresh_trust.roster.network_id() != trust.roster.network_id()
        || !receive_hops(access, &fresh_trust.roster).contains(&hop)
    {
        return;
    }
    let time = now();
    let mut acknowledged = Vec::new();
    for packet in response.packets.into_iter().take(POLL_LIMIT) {
        if !access.host.owns(&packet.header.workspace_id)
            || local.claims.server_id != packet.header.recipient_id
            || local.claims.workspace_id.as_deref() != Some(&packet.header.workspace_id)
            || !fresh_trust.confirms(&packet.sender, time)
            || !fresh_trust.confirms(&packet.recipient, time)
            || crypto::verify_packet(&trust.issuer, &packet, trust.roster.network_id(), time)
                .is_err()
        {
            continue;
        }
        let Ok(payload) = transport.identity.open(&packet) else {
            continue;
        };
        let accepted = if payload == PROBE {
            record_probe(access, &packet.header, time)
        } else if let Some(payload) = payload.strip_prefix(super::media::PREFIX) {
            super::media::receive(access, &fresh_trust, local, &packet.header, payload).await
        } else if let Some(payload) = payload.strip_prefix(super::chat::PREFIX) {
            super::chat::receive(access, &fresh_trust, local, &packet.header, payload).await
        } else {
            super::journal::receive(access, &fresh_trust, local, &packet.header, &payload).await
        };
        if accepted.is_err() {
            continue;
        }
        acknowledged.push(packet.header.id);
    }
    if !acknowledged.is_empty()
        && let Ok(ack) = transport
            .identity
            .poll(hop.server_id.clone(), local.clone(), acknowledged)
    {
        let _ = request_poll(access, &hop, ack).await;
    }
}

fn record_probe(access: &Access, header: &PacketHeader, time: u64) -> Result<(), Error> {
    let workspace = access.host.runtime.workspace.read().unwrap();
    if !workspace
        .as_ref()
        .is_some_and(|active| active.id == header.workspace_id)
    {
        return Err(invalid());
    }
    let mut received = access
        .anchor_transport
        .received_probes
        .lock()
        .map_err(|_| unavailable())?;
    if received.iter().any(|item| {
        item.id == header.id
            && item.sender_id == header.sender_id
            && item.workspace_id == header.workspace_id
            && item.network_id == header.network_id
    }) {
        return Ok(());
    }
    if received.len() >= PROBES_LIMIT {
        let expired = received
            .iter()
            .position(|item| item.expires_at_ms <= time)
            .ok_or_else(unavailable)?;
        received.remove(expired);
    }
    received.push_back(header.clone());
    Ok(())
}
