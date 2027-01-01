//! Single-frame pull for rendered programs. Binary replies never enter the event journal.
use super::*;
use acheflow_media_api::{access::Session, server_workspace::ProjectId};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub(in crate::access) const PATH: &str = "/api/server-membership/program-frame";
pub(super) const PREFIX: &[u8] = b"acheflow-program-frame-v2\0";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct Stream {
    workspace_id: String,
    project_id: ProjectId,
    server_id: String,
    run_id: String,
}
#[derive(Serialize, Deserialize)]
struct Pull {
    stream: Stream,
    actor: Session,
}

pub(super) struct Pending {
    peer: String,
    network: String,
    workspace: String,
    reply: oneshot::Sender<Vec<u8>>,
}

fn allowed(actor: &Principal) -> bool {
    actor.all(&[P::StudioView, P::ChatRead]) && actor.workspace_management()
}

pub(in crate::access) async fn frame(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(stream): Json<Stream>,
) -> Result<Response, Error> {
    let authorize = || grant.current().filter(allowed).ok_or_else(denied);
    let actor = authorize()?.0;
    if actor.project_id != stream.project_id {
        return Err(denied());
    }
    let epoch = access.registry.attest(&actor, now()).ok_or_else(denied)?;
    let transport = &access.anchor_transport;
    let trust = transport.trust(&access)?;
    let local = probes::active_proof(&access, &trust)?;
    let workspace = stream.workspace_id.clone();
    if !access.host.owns(&workspace) || local.claims.workspace_id.as_deref() != Some(&workspace) {
        return Err(denied());
    }
    let peer = stream.server_id.clone();
    let recipient = chat::member(&trust, &peer, &workspace)?;
    let id = registry::random(16)?;
    let mut payload = [PREFIX, b"Q", id.as_bytes()].concat();
    serde_json::to_writer(&mut payload, &Pull { stream, actor }).map_err(|_| invalid())?;
    let packet = transport.identity.seal(local, recipient, &payload)?;
    let (reply, rx) = oneshot::channel();
    {
        let mut pending = transport.frames.lock().unwrap();
        pending.retain(|_, entry| !entry.reply.is_closed());
        if pending.len() >= 4 {
            return Err(unavailable());
        }
        pending.insert(
            id,
            Pending {
                peer: peer.clone(),
                network: packet.header.network_id.clone(),
                workspace: workspace.clone(),
                reply,
            },
        );
    }
    let bytes = tokio::time::timeout(Duration::from_secs(8), async {
        deliver(&access, &trust.roster, &packet).await?;
        rx.await.map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())??;
    if access.registry.attest(&authorize()?.0, now()) != Some(epoch) {
        return Err(denied());
    }
    chat::member(&transport.trust(&access)?, &peer, &workspace)?;
    if !access.host.owns(&workspace) || bytes.is_empty() {
        return Err(unavailable());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

pub(super) async fn receive(
    access: &Access,
    trust: &Trust,
    local: &MemberProof,
    header: &PacketHeader,
    payload: &[u8],
) -> Result<(), Error> {
    let (head, body) = payload.split_at_checked(33).ok_or_else(invalid)?;
    let id = std::str::from_utf8(&head[1..]).map_err(|_| invalid())?;
    if !valid_packet_id(id) {
        return Err(invalid());
    }
    let recipient = chat::member(trust, &header.sender_id, &header.workspace_id)?;
    match head[0] {
        b'R' => {
            let mut slots = access.anchor_transport.frames.lock().unwrap();
            if slots.get(id).is_some_and(|p| {
                p.peer == header.sender_id
                    && p.workspace == header.workspace_id
                    && p.network == header.network_id
            }) && let Some(p) = slots.remove(id)
            {
                let _ = p.reply.send(body.to_vec());
            }
        }
        b'Q' => {
            let Pull { actor, stream } = serde_json::from_slice(body).map_err(|_| invalid())?;
            let mut bytes = [PREFIX, b"R", id.as_bytes()].concat();
            if actor.server_id == header.sender_id
                && actor.device.user_id == actor.user.id
                && actor.device.expires_at_ms > now()
                && actor.project_id == stream.project_id
                && access
                    .registry
                    .project_peer(&actor, now())
                    .is_some_and(|s| allowed(&Principal(s)))
                && stream.workspace_id == header.workspace_id
                && stream.server_id == local.claims.server_id
                && access
                    .registry
                    .workspace_group(&stream.workspace_id)
                    .is_some_and(|g| g.network_id == header.network_id)
                && let Some(jpeg) = snapshot(access, &stream).await
            {
                bytes.extend(jpeg);
            }
            let packet = access
                .anchor_transport
                .identity
                .seal(local.clone(), recipient, &bytes)?;
            deliver(access, &trust.roster, &packet).await?;
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

async fn snapshot(access: &Access, stream: &Stream) -> Option<Vec<u8>> {
    let runtime = &access.host.runtime;
    let matches = |f: &&crate::compositor::RunningFormat| {
        f.workspace_id == stream.workspace_id
            && f.project_id == stream.project_id
            && f.run_id == stream.run_id
            && !f.cancel.is_cancelled()
    };
    let (frame, cancel) = {
        let formats = runtime.formats.lock().await;
        let f = formats.iter().find(matches)?;
        (f.frame.borrow().clone(), f.cancel.clone())
    };
    let jpeg = tokio::task::spawn_blocking(move || {
        let image = image::DynamicImage::ImageRgb8((*frame).clone()).thumbnail(320, 180);
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 75)
            .encode_image(&image)
            .ok()?;
        (bytes.len() + PREFIX.len() + 33 <= MAX_PAYLOAD).then_some(bytes)
    })
    .await
    .ok()??;
    (!cancel.is_cancelled() && access.host.owns(&stream.workspace_id)).then_some(jpeg)
}
