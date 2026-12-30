use super::*;
use crate::access::registry::project_events::{DeliveryReceipt, PendingDelivery};
use acheflow_extension_api::integration::valid_id;
use acheflow_media_api::peer_messages::{ANCHOR_PROJECT_EVENTS, ANCHOR_TEAM_CHAT, project_topic};
use acheflow_media_api::project_events::{EventInput, EventKind, ProjectEvent};
use futures_util::{StreamExt, stream};
use std::sync::atomic::Ordering;

const SEND_BATCH: usize = 4;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Delivery {
    TeamChat {
        input: EventInput,
    },
    TeamChatReceipt {
        user_id: String,
        message_id: String,
    },
    ProjectObservation {
        id: String,
        input: EventInput,
    },
    ProjectObservationReceipt {
        id: String,
        project_id: acheflow_media_api::server_workspace::ProjectId,
    },
}

pub(in crate::access) fn enabled(access: &Access) -> bool {
    access
        .registry
        .anchor_roster()
        .is_some_and(|roster| !roster.anchors.is_empty())
}

pub(in crate::access) async fn queue(
    access: Arc<Access>,
    workspace: String,
    input: EventInput,
) -> Result<(), Error> {
    let trust = access.anchor_transport.trust(&access)?;
    let local = super::probes::active_proof(&access, &trust)?;
    if local.claims.workspace_id.as_deref() != Some(&workspace) {
        return Err(Error(409, "Project is not active on this server."));
    }
    let recipients = access
        .registry
        .anchor_delivery_peers(&workspace, &[ANCHOR_TEAM_CHAT])?;
    let network = trust.roster.network_id().to_owned();
    tokio::task::spawn_blocking(move || {
        let active = access.host.runtime.workspace.read().unwrap();
        if !active.as_ref().is_some_and(|active| active.id == workspace) {
            return Err(Error(409, "Project is not active on this server."));
        }
        access.registry.queue_anchored_events(
            &workspace,
            vec![PendingDelivery {
                network,
                input,
                recipients,
                observation_id: None,
            }],
        )
    })
    .await
    .map_err(|_| unavailable())?
}

pub(in crate::access) async fn queue_observations(
    access: Arc<Access>,
    network: String,
    workspace: String,
    observations: Vec<(String, EventInput)>,
) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || {
        let active = access.host.runtime.workspace.read().unwrap();
        if !active.as_ref().is_some_and(|active| active.id == workspace) {
            return Err(Error(409, "Project is not active on this server."));
        }
        let mut recipients_by_topic = BTreeMap::new();
        let mut deliveries = Vec::with_capacity(observations.len());
        for (id, input) in observations {
            if input.project_id.as_ref() != active.as_ref().map(|w| &w.project_id) {
                return Err(Error(409, "Project is not active on this server."));
            }
            let topics = if super::super::project_events::requires_explicit_topic(&input.event) {
                vec![ANCHOR_PROJECT_EVENTS, project_topic(&input.event)]
            } else {
                vec![ANCHOR_PROJECT_EVENTS]
            };
            let recipients = match recipients_by_topic.entry(topics) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let peers = access
                        .registry
                        .anchor_delivery_peers(&workspace, entry.key())?;
                    entry.insert(peers)
                }
            };
            deliveries.push(PendingDelivery {
                network: network.clone(),
                recipients: recipients.clone(),
                input,
                observation_id: Some(id),
            });
        }
        access
            .registry
            .queue_anchored_events(&workspace, deliveries)
    })
    .await
    .map_err(|_| unavailable())?
}

pub(super) async fn receive(
    access: &Arc<Access>,
    trust: &Trust,
    local: &MemberProof,
    header: &PacketHeader,
    payload: &[u8],
) -> Result<(), Error> {
    let delivery: Delivery = serde_json::from_slice(payload).map_err(|_| invalid())?;
    let header = header.clone();
    let operation = {
        let access = access.clone();
        let header = header.clone();
        tokio::task::spawn_blocking(move || apply(&access, &header, delivery))
    };
    if let Some(receipt) = operation.await.map_err(|_| unavailable())?? {
        let sender = trust
            .members
            .get(&header.sender_id)
            .filter(|proof| proof.claims.workspace_id == local.claims.workspace_id)
            .cloned()
            .ok_or_else(unavailable)?;
        let payload = serde_json::to_vec(&receipt).map_err(|_| invalid())?;
        let packet = access
            .anchor_transport
            .identity
            .seal(local.clone(), sender, &payload)?;
        deliver(access, &trust.roster, &packet).await?;
    }
    Ok(())
}

fn apply(
    access: &Access,
    header: &PacketHeader,
    delivery: Delivery,
) -> Result<Option<Delivery>, Error> {
    let active = access.host.runtime.workspace.read().unwrap();
    if !active
        .as_ref()
        .is_some_and(|workspace| workspace.id == header.workspace_id)
        || !access.registry.anchor_roster().is_some_and(|roster| {
            roster.network_id() == header.network_id && !roster.anchors.is_empty()
        })
    {
        return Err(Error(409, "Project is not active on this server."));
    }
    match delivery {
        Delivery::TeamChat { input } => {
            let ProjectEvent::TeamChat { message } = &input.event else {
                return Err(invalid());
            };
            let receipt = Delivery::TeamChatReceipt {
                user_id: message.user_id.clone(),
                message_id: message.id.clone(),
            };
            access.registry.record_anchored_event(
                &header.workspace_id,
                &header.network_id,
                &header.sender_id,
                input,
            )?;
            Ok(Some(receipt))
        }
        Delivery::TeamChatReceipt {
            user_id,
            message_id,
        } => {
            if !valid_id(&user_id, 64) || !valid_id(&message_id, 128) {
                return Err(invalid());
            }
            access.registry.acknowledge_delivery(
                &header.workspace_id,
                &header.network_id,
                &header.sender_id,
                DeliveryReceipt::TeamChat {
                    user_id: &user_id,
                    message_id: &message_id,
                },
            )?;
            Ok(None)
        }
        Delivery::ProjectObservation { id, input } => {
            let project_id = input.project_id.clone().ok_or_else(invalid)?;
            if input.project_id.as_ref() != active.as_ref().map(|w| &w.project_id)
                || input.event.kind() == EventKind::TeamChat
                || !valid_observation_id(&id)
            {
                return Err(invalid());
            }
            access.registry.record_anchored_event(
                &header.workspace_id,
                &header.network_id,
                &header.sender_id,
                input,
            )?;
            Ok(Some(Delivery::ProjectObservationReceipt { id, project_id }))
        }
        Delivery::ProjectObservationReceipt { id, project_id } => {
            if !valid_observation_id(&id) {
                return Err(invalid());
            }
            access.registry.acknowledge_delivery(
                &header.workspace_id,
                &header.network_id,
                &header.sender_id,
                DeliveryReceipt::Observation(&project_id, &id),
            )?;
            Ok(None)
        }
    }
}

fn valid_observation_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) async fn flush(access: &Arc<Access>) {
    let Ok(trust) = access.anchor_transport.trust(access) else {
        return;
    };
    if trust.roster.anchors.is_empty() {
        return;
    }
    let Ok(local) = super::probes::active_proof(access, &trust) else {
        return;
    };
    let Some(workspace) = local.claims.workspace_id.clone() else {
        return;
    };
    let pending = {
        let access = access.clone();
        let network = trust.roster.network_id().to_owned();
        tokio::task::spawn_blocking(move || {
            let project = access.host.active_project_id(&workspace);
            access
                .registry
                .pending_deliveries(&workspace, &network, project.as_ref())
        })
        .await
    };
    let Ok(Ok(pending)) = pending else { return };
    let time = now();
    let active_project = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .filter(|workspace| Some(&workspace.id) == local.claims.workspace_id.as_ref())
        .map(|workspace| workspace.project_id.clone());
    let candidates = pending
        .iter()
        .filter(|entry| {
            entry.input.project_id.is_none() || entry.input.project_id == active_project
        })
        .flat_map(|entry| {
            let trust = &trust;
            let workspace = &local.claims.workspace_id;
            entry.recipients.iter().filter_map(move |id| {
                let peer = trust.members.get(id)?;
                (&peer.claims.workspace_id == workspace && trust.confirms(peer, time))
                    .then_some((entry, peer))
            })
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return;
    }
    let offset = access
        .anchor_transport
        .journal_cursor
        .fetch_add(SEND_BATCH, Ordering::Relaxed)
        % candidates.len();
    let batch = candidates
        .iter()
        .cycle()
        .skip(offset)
        .take(SEND_BATCH.min(candidates.len()))
        .map(|&(entry, peer)| {
            let input = entry.input.clone();
            let delivery = match &entry.observation_id {
                Some(id) => Delivery::ProjectObservation {
                    id: id.clone(),
                    input,
                },
                None => Delivery::TeamChat { input },
            };
            (delivery, peer.clone())
        })
        .collect::<Vec<_>>();
    stream::iter(batch)
        .for_each_concurrent(SEND_BATCH, |(delivery, peer)| {
            let trust = &trust;
            let local = &local;
            async move {
                if let Ok(payload) = serde_json::to_vec(&delivery)
                    && let Ok(packet) =
                        access
                            .anchor_transport
                            .identity
                            .seal(local.clone(), peer, &payload)
                {
                    let _ = deliver(access, &trust.roster, &packet).await;
                }
            }
        })
        .await;
}

pub(super) async fn sync(access: &Arc<Access>) {
    let mut ticks = tokio::time::interval(Duration::from_secs(5));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        flush(access).await;
    }
}
