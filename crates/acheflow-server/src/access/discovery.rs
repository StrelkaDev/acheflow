//! Pull live snapshots over the authenticated workspace transport. Never merge with an old page.
use super::*;
use acheflow_extension_api::{
    client_execution::Capability as C,
    discovery::{Descriptor, Kind},
};
use acheflow_media_api::discovery::{Directory, Instance, Query, VERSION};
use anchor_transport::chat::{self, Request as PeerRequest, Response};
use futures_util::{StreamExt, stream};

pub(super) const PATH: &str = "/api/server-membership/extension-instances";
const LEASE_MS: u64 = 15_000;

pub(super) fn allowed(p: &Principal) -> bool {
    p.any(&[
        P::ExtensionsRun,
        P::ExtensionsConfigure,
        P::ChatRead,
        P::ServerChatSend,
        P::ChatDelete,
        P::UserTimeout,
        P::InteractiveManage,
        P::StudioView,
        P::InteractiveView,
    ])
}

pub(super) fn visible(p: &Principal, d: &Descriptor) -> bool {
    match (d.kind, d.capability) {
        (Kind::Event, Some(C::ChatRead)) => p.allows(P::ChatRead),
        (Kind::Event, Some(C::AudienceRead)) => p.allows(P::InteractiveView),
        (Kind::Action, Some(C::ChatSend)) => p.allows(P::ServerChatSend),
        (Kind::Action, Some(C::ChatDelete)) => p.allows(P::ChatDelete),
        (Kind::Action, Some(C::UserTimeout)) => p.allows(P::UserTimeout),
        (Kind::Action, Some(C::InteractionTrigger)) => {
            p.all(&[P::InteractiveManage, P::ScenesManage])
        }
        (Kind::Panel, None) => p.all(&P::EXTENSION_PANEL_ACTION),
        (Kind::Source, None) => p.allows(P::StudioView),
        (Kind::State, None) => p.any(&[P::ExtensionsConfigure, P::ExtensionsRun]),
        _ => false,
    }
}

fn filter(directory: &mut Directory, p: &Principal, time: u64) {
    directory.instances.retain_mut(|i| {
        i.operations.retain(|d| visible(p, d));
        i.expires_at_ms = i
            .expires_at_ms
            .min(p.0.device.expires_at_ms)
            .min(time.saturating_add(LEASE_MS));
        i.expires_at_ms > time && !i.operations.is_empty()
    });
}

pub(super) async fn local(access: &Access, workspace: &str, p: &Principal) -> Directory {
    let host = &access.host;
    let host_id = access.server_id();
    let mut instances = host
        .providers
        .advertisements(host, workspace, &host_id, now())
        .await;
    let guests = host.guests.lock().await;
    for (id, task) in guests.iter() {
        if let Some((generation, operations)) = task.advertisement(host, workspace, id) {
            instances.push(Instance {
                version: task.version.clone(),
                route_api: Some(acheflow_media_api::discovery::ROUTE_API.into()),
                host_id: host_id.clone(),
                instance_id: format!("logic.{id}"),
                extension_id: id.clone(),
                generation,
                expires_at_ms: now() + LEASE_MS,
                operations,
            });
        }
    }
    let mut directory = Directory {
        version: VERSION,
        workspace_id: workspace.into(),
        instances,
    };
    filter(&mut directory, p, now());
    directory
}

pub(super) async fn handle(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(query): Json<Query>,
) -> Result<Json<Directory>, Error> {
    if query.version != VERSION {
        return Err(Error(422, "Unsupported discovery version."));
    }
    let workspace = query.workspace_id.as_str();
    let authorize = || grant.current().filter(allowed).ok_or_else(denied);
    let principal = authorize()?;
    if !access.host.owns(workspace) {
        return Err(denied());
    }
    let group = access.registry.workspace_group(workspace);
    let peers = if group.is_some() {
        chat::discovery_peers(&access, workspace)
    } else {
        vec![]
    };
    let requests = stream::iter(peers)
        .map(|peer| {
            let access = &access;
            let actor = Box::new(principal.0.clone());
            async move {
                let Response::Instances { directory } =
                    chat::call(access, workspace, &peer, PeerRequest::Discover { actor })
                        .await
                        .ok()?
                else {
                    return None;
                };
                let mut ids = std::collections::BTreeSet::new();
                if directory.version != VERSION
                    || directory.workspace_id != workspace
                    || directory.instances.len() > 128
                    || directory.instances.iter().any(|i| {
                        i.host_id != peer
                            || !acheflow_extension_api::integration::valid_provider_id(
                                &i.extension_id,
                            )
                            || !acheflow_extension_api::integration::valid_id(&i.generation, 128)
                            || !ids.insert(&i.instance_id)
                            || !["logic", "provider"]
                                .iter()
                                .any(|kind| i.instance_id == format!("{kind}.{}", i.extension_id))
                            || acheflow_extension_api::discovery::validate(&i.operations).is_err()
                    })
                {
                    return None;
                }
                Some((peer, directory.instances))
            }
        })
        .buffer_unordered(8);
    tokio::pin!(requests);
    let mut remote = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(9), async {
        while let Some(page) = requests.next().await {
            if let Some(page) = page {
                remote.push(page)
            }
        }
    })
    .await;
    let mut directory = local(&access, workspace, &principal).await;
    if !access.host.owns(workspace) || group != access.registry.workspace_group(workspace) {
        return Err(denied());
    }
    let current = chat::discovery_peers(&access, workspace);
    for (peer, instances) in remote {
        if current.contains(&peer) {
            directory.instances.extend(instances)
        }
    }
    filter(&mut directory, &authorize()?, now());
    directory
        .instances
        .sort_by(|a, b| (&a.host_id, &a.instance_id).cmp(&(&b.host_id, &b.instance_id)));
    Ok(Json(directory))
}
