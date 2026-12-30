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
    Media {
        project_id: acheflow_media_api::server_workspace::ProjectId,
        change: Option<workspace_quorum::media::Record>,
    },
    Subscribe {
        actor: Box<acheflow_media_api::access::Session>,
        query: Box<acheflow_media_api::routes::Subscription>,
    },
    Jobs {
        actor: Box<acheflow_media_api::access::Session>,
        project_id: acheflow_media_api::server_workspace::ProjectId,
    },
    Discover {
        actor: Box<acheflow_media_api::access::Session>,
    },
    Catalog {
        actor: Box<acheflow_media_api::access::Session>,
        operation: acheflow_media_api::server_workspace::CatalogOperation,
    },
    Exchange {
        exchange: Exchange,
    },
    Published {
        authorization: Box<routing::Authorization>,
    },
    Authorize {
        project_id: acheflow_media_api::server_workspace::ProjectId,
        revision: u64,
        send: Box<acheflow_media_api::remote_chat::WorkspaceCommand>,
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
    Media {
        record: workspace_quorum::media::Record,
    },
    Events {
        page: acheflow_media_api::routes::Page,
    },
    Jobs {
        jobs: Vec<jobs::Job>,
    },
    Instances {
        directory: acheflow_media_api::discovery::Directory,
    },
    Catalog {
        catalog: Box<acheflow_media_api::server_workspace::ProjectCatalog>,
    },
    Rejected {
        status: u16,
    },
    Page {
        page: ExchangePage,
    },
    Authorized {
        authorization: Box<routing::Authorization>,
    },
    Verified {
        current: bool,
    },
    Unavailable,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "direction", rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Request { id: String, request: Request },
    Response { id: String, reply: Response },
}

pub(super) struct PendingReply {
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

pub(super) fn member(trust: &Trust, id: &str, workspace: &str) -> Result<MemberProof, Error> {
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
        pending.retain(|_, prior| !prior.channel.is_closed());
        if pending.len() >= 16 {
            return Err(unavailable());
        }
        pending.insert(
            id,
            PendingReply {
                network: packet.header.network_id.clone(),
                workspace: workspace.into(),
                peer: peer.into(),
                channel,
            },
        );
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
            if slot.get(&id).is_some_and(|pending| {
                header.sender_id == pending.peer
                    && header.network_id == pending.network
                    && header.workspace_id == pending.workspace
            }) && let Some(pending) = slot.remove(&id)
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
        Request::Media { project_id, change } => {
            match workspace_quorum::media::serve(access, workspace, actor, project_id, change).await
            {
                Ok(record) => Response::Media { record },
                Err(Error(409, _)) => Response::Rejected { status: 409 },
                _ => Response::Unavailable,
            }
        }
        Request::Subscribe {
            actor: session,
            query,
        } => {
            if session.server_id != actor
                || session.user.id != session.device.user_id
                || session.device.expires_at_ms <= now()
                || query.stream.workspace_id != workspace
            {
                return Response::Rejected { status: 403 };
            }
            match routing::serve(access, &Principal(*session), &query).await {
                Some(page) => Response::Events { page },
                None => Response::Rejected { status: 403 },
            }
        }
        Request::Jobs {
            actor: session,
            project_id,
        } => {
            if session.server_id != actor
                || session.user.id != session.device.user_id
                || session.device.expires_at_ms <= now()
                || access.host.active_project_id(workspace).as_ref() != Some(&project_id)
            {
                return Response::Rejected { status: 403 };
            }
            let p = Principal(*session);
            if !p.workspace_management() || !discovery::allowed(&p) {
                return Response::Rejected { status: 403 };
            }
            let target = acheflow_media_api::server_workspace::ProjectTarget {
                workspace_id: workspace.into(),
                project_id,
            };
            Response::Jobs {
                jobs: jobs::snapshot(access, &target).await,
            }
        }
        Request::Discover { actor: session } => {
            if session.server_id != actor
                || session.user.id != session.device.user_id
                || session.device.expires_at_ms <= now()
            {
                return Response::Rejected { status: 403 };
            }
            let principal = Principal(*session);
            if !discovery::allowed(&principal) {
                return Response::Rejected { status: 403 };
            }
            Response::Instances {
                directory: discovery::local(access, workspace, &principal).await,
            }
        }
        Request::Catalog {
            actor: session,
            operation,
        } => {
            if session.server_id != actor
                || session.user.id != session.device.user_id
                || session.device.expires_at_ms <= now()
                || !Principal(*session).workspace_management()
            {
                return Response::Rejected { status: 403 };
            }
            if workspace_quorum::writable(access) != Some(true) {
                return Response::Unavailable;
            }
            match workspace_quorum::catalog(access, workspace, operation).await {
                Ok(catalog) => Response::Catalog {
                    catalog: Box::new(catalog),
                },
                Err(Error(status, _)) => Response::Rejected { status },
            }
        }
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
        Request::Published { authorization } => Response::Verified {
            current: authorization.target.host_id == actor
                && authorization.stream.workspace_id == workspace
                && authorization.published(access).await,
        },
        Request::Authorize {
            project_id,
            revision,
            send,
        } => {
            match remote_chat::verify_route(access, workspace, &project_id, actor, revision, &send)
                .await
            {
                Some(auth) => Response::Authorized {
                    authorization: Box::new(auth),
                },
                None => Response::Rejected { status: 403 },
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

pub(in crate::access) fn discovery_peers(access: &Access, workspace: &str) -> Vec<String> {
    let Ok(trust) = access.anchor_transport.trust(access) else {
        return vec![];
    };
    let local = access.server_id();
    trust
        .members
        .keys()
        .filter(|id| **id != local && member(&trust, id, workspace).is_ok())
        .cloned()
        .collect()
}
