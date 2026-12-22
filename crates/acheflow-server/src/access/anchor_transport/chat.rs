use super::*;
use acheflow_media_api::{
    remote_chat::{Exchange, ExchangePage},
    server_membership::{ServerMember, ServerRole},
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub(super) const PREFIX: &[u8] = b"acheflow-anchor-chat-v1\0";
const REPLY_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::access) enum Request {
    Exchange {
        exchange: Exchange,
    },
    Verify {
        project_id: acheflow_media_api::server_workspace::ProjectId,
        revision: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interaction: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::access) enum Response {
    Page { page: ExchangePage },
    Verified { current: bool },
    Unavailable,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "direction", rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Request { id: String, request: Request },
    Response { id: String, reply: Response },
}

pub(super) struct PendingReply {
    id: String,
    network: String,
    workspace: String,
    peer: String,
    channel: oneshot::Sender<Response>,
}

fn encode(mut message: Message) -> Result<Vec<u8>, Error> {
    loop {
        let mut bytes = PREFIX.to_vec();
        serde_json::to_writer(&mut bytes, &message).map_err(|_| invalid())?;
        if bytes.len() <= MAX_PAYLOAD {
            return Ok(bytes);
        }
        let (senders, interactions) = match &mut message {
            Message::Request {
                request: Request::Exchange { exchange },
                ..
            } => (&mut exchange.senders, &mut exchange.interaction_executors),
            Message::Response {
                reply: Response::Page { page },
                ..
            } => (&mut page.senders, &mut page.interaction_executors),
            _ => return Err(invalid()),
        };
        if senders.is_empty() && interactions.is_empty() {
            return Err(invalid());
        }
        senders.truncate(senders.len() / 2);
        interactions.truncate(interactions.len() / 2);
    }
}

fn member(trust: &Trust, id: &str, workspace: &str) -> Result<MemberProof, Error> {
    trust
        .members
        .get(id)
        .filter(|proof| {
            proof.claims.workspace_id.as_deref() == Some(workspace) && trust.confirms(proof, now())
        })
        .cloned()
        .ok_or_else(unavailable)
}

pub(in crate::access) async fn call(
    access: &Access,
    workspace: &str,
    peer: &str,
    request: Request,
) -> Result<Response, Error> {
    let transport = &access.anchor_transport;
    let trust = transport.trust(access)?;
    let local = probes::active_proof(access, &trust)?;
    if local.claims.workspace_id.as_deref() != Some(workspace) {
        return Err(unavailable());
    }
    if peer == local.claims.server_id {
        return Ok(apply(access, &trust, workspace, peer, request).await);
    }
    let recipient = member(&trust, peer, workspace)?;
    let id = registry::random(16)?;
    let packet = transport.identity.seal(
        local,
        recipient,
        &encode(Message::Request {
            id: id.clone(),
            request,
        })?,
    )?;
    let (channel, reply) = oneshot::channel();
    {
        let mut pending = transport.chat_reply.lock().map_err(|_| unavailable())?;
        if pending
            .as_ref()
            .is_some_and(|prior| !prior.channel.is_closed())
        {
            return Err(unavailable());
        }
        *pending = Some(PendingReply {
            id,
            network: packet.header.network_id.clone(),
            workspace: workspace.into(),
            peer: peer.into(),
            channel,
        });
    }
    tokio::time::timeout(REPLY_TIMEOUT, async {
        deliver(access, &trust.roster, &packet).await?;
        reply.await.map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())?
}

pub(super) async fn receive(
    access: &Access,
    trust: &Trust,
    local: &MemberProof,
    header: &PacketHeader,
    payload: &[u8],
) -> Result<(), Error> {
    match serde_json::from_slice(payload).map_err(|_| invalid())? {
        Message::Request { id, request } => {
            if !valid_packet_id(&id) {
                return Err(invalid());
            }
            let recipient = member(trust, &header.sender_id, &header.workspace_id)?;
            let reply = apply(
                access,
                trust,
                &header.workspace_id,
                &header.sender_id,
                request,
            )
            .await;
            let response = access.anchor_transport.identity.seal(
                local.clone(),
                recipient,
                &encode(Message::Response { id, reply })?,
            )?;
            deliver(access, &trust.roster, &response).await?;
        }
        Message::Response { id, reply } => {
            let mut slot = access
                .anchor_transport
                .chat_reply
                .lock()
                .map_err(|_| unavailable())?;
            if slot.as_ref().is_some_and(|pending| {
                id == pending.id
                    && header.sender_id == pending.peer
                    && header.network_id == pending.network
                    && header.workspace_id == pending.workspace
            }) && let Some(pending) = slot.take()
            {
                let _ = pending.channel.send(reply);
            }
        }
    }
    Ok(())
}

async fn apply(
    access: &Access,
    trust: &Trust,
    workspace: &str,
    actor: &str,
    request: Request,
) -> Response {
    if !access.host.owns(workspace)
        || access
            .registry
            .workspace_group(workspace)
            .is_none_or(|group| group.network_id != trust.roster.network_id())
    {
        return Response::Unavailable;
    }
    match request {
        Request::Exchange { exchange } if exchange.workspace_id == workspace => {
            let mut roster = trust.roster.clone();
            roster.members.push(ServerMember {
                id: roster.coordinator_id.clone(),
                name: roster.coordinator_id.clone(),
                role: ServerRole::Live,
            });
            roster.coordinator_id = access.server_id();
            roster
                .members
                .retain(|entry| member(trust, &entry.id, workspace).is_ok());
            match super::super::remote_chat::anchored_exchange(access, actor, &roster, exchange)
                .await
            {
                Ok(page) => Response::Page { page },
                Err(_) => Response::Unavailable,
            }
        }
        Request::Verify {
            project_id,
            revision,
            interaction,
        } => Response::Verified {
            current: super::super::remote_chat::current_assignment(
                access,
                workspace,
                &project_id,
                actor,
                revision,
                interaction,
            )
            .await,
        },
        _ => Response::Unavailable,
    }
}
