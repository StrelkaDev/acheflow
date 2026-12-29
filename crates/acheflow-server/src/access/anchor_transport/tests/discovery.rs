use super::*;
use acheflow_extension_api::client_execution::{Capability, CapabilityGrant};
use acheflow_media_api::{
    discovery::Directory as Snapshot,
    server_workspace::{SavedExecutorRules, SharedExecutorRules},
};

fn install(peer: &Access, id: &str, grant: CapabilityGrant) {
    let (fixture, w) = crate::providers::tests::fixture();
    let mut package = fixture.provider(id).unwrap();
    let manifest = &mut package.manifest;
    let descriptors = if id == "alpha" {
        manifest.supported_actions = Some(vec!["chat.send".into()]);
        json!([{"kind":"event","id":"chat.message","schema_version":1,"capability":"chat.read"},{"kind":"action","id":"chat.send","schema_version":1,"capability":"chat.send"}])
    } else {
        package.module = include_bytes!("../../../../tests/fixtures/audience.wasm").to_vec();
        manifest.capabilities.push("audience".into());
        manifest.subscriptions.clear();
        manifest.supported_actions = Some(vec![]);
        json!([{"kind":"event","id":"audience.sample","schema_version":1,"capability":"audience.read"}])
    };
    manifest.descriptors = serde_json::from_value(descriptors).unwrap();
    manifest.validate().unwrap();
    peer.host
        .provider_catalog
        .write()
        .unwrap()
        .installed
        .insert(id.into(), package);
    peer.host.providers.set_server(&peer.server_id()).unwrap();
    let mut workspace = peer.host.runtime.workspace.write().unwrap();
    let local = workspace.as_mut().unwrap();
    local
        .server_integrations
        .insert(id.into(), w.server_integrations[id].clone());
    local.client_capabilities.push(grant);
}

async fn discover(origin: &Arc<Access>, token: &str, a: &Arc<Access>, b: &Arc<Access>) -> Snapshot {
    let app = origin.protect(origin.routes());
    let query = json!({"workspace_id":"live","version":1});
    let poll = async {
        loop {
            for peer in [a, b, origin] {
                poll_inbox(peer).await;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let response = tokio::select! {
        result = request(&app, Method::POST, crate::access::discovery::PATH, query, Some(token)) => result,
        _ = poll => unreachable!(),
    };
    assert_eq!(response.status(), 200);
    serde_json::from_value(read(response).await).unwrap()
}

#[tokio::test]
async fn discovery_across_hosts() {
    let ([(_dir, _anchor), (_ad, a), (_bd, b), (od, origin)], anchor_task) =
        workspace_network().await;
    let stop = tokio_util::sync::CancellationToken::new();
    let raft =
        [&a, &b].map(|peer| tokio::spawn(workspace_quorum::sync(peer.clone(), stop.clone())));
    let grants = ["alpha", "beta"].map(|id| CapabilityGrant {
        provider: id.into(),
        account_id: "bot".into(),
        channel_id: "channel".into(),
        capabilities: [
            Capability::ChatRead,
            Capability::ChatSend,
            Capability::AudienceRead,
        ]
        .into(),
    });
    let rules = SharedExecutorRules::Restricted {
        grants: grants.to_vec(),
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            for peer in [&a, &b] {
                if workspace_quorum::writable(peer) == Some(true)
                    && workspace_quorum::save_rules(
                        peer,
                        SavedExecutorRules {
                            project_id: test_project(),
                            workspace_id: "live".into(),
                            revision: 0,
                            rules: rules.clone(),
                        },
                    )
                    .await
                    .is_ok()
                {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    for (peer, grant) in [(&a, &grants[0]), (&b, &grants[1])] {
        install(peer, &grant.provider, grant.clone());
        tokio::time::timeout(Duration::from_secs(8), async {
            while peer
                .host
                .workspace_executor_rules(&peer.host.runtime.saved_state().1.unwrap())
                != rules
            {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        peer.host.snapshot(0, 0);
        peer.host.providers.reconcile(&peer.host).await;
        tokio::time::timeout(Duration::from_secs(6), async {
            while peer
                .host
                .providers
                .advertisements(&peer.host, "live", &peer.server_id(), now())
                .await
                .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{:?}", peer.host.snapshot(0, 0).server_providers));
    }
    let token = od.owner();
    let first = discover(&origin, &token, &a, &b).await;
    assert_eq!(first.instances.len(), 2, "{first:?}");
    let alpha = first
        .instances
        .iter()
        .find(|i| i.host_id == a.server_id())
        .unwrap();
    assert_eq!(alpha.operations.len(), 2);
    assert_eq!(
        first
            .instances
            .iter()
            .find(|i| i.host_id == b.server_id())
            .unwrap()
            .operations[0]
            .id,
        "audience.sample"
    );
    let selected = |page: &Snapshot, t| {
        page.resolve(
            &alpha.host_id,
            &alpha.instance_id,
            &alpha.generation,
            &alpha.operations[1],
            t,
        )
        .is_some()
    };
    assert!(selected(&first, now()));
    assert!(!selected(&first, alpha.expires_at_ms));
    a.host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .client_capabilities[0]
        .capabilities
        .remove(&Capability::ChatSend);
    let revoked = discover(&origin, &token, &a, &b).await;
    assert!(!selected(&revoked, now()));
    assert_eq!(revoked.instances.len(), 2);
    b.host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .server_integrations
        .get_mut("beta")
        .unwrap()
        .enabled = false;
    b.host.providers.reconcile(&b.host).await;
    assert_eq!(discover(&origin, &token, &a, &b).await.instances.len(), 1);

    // A duplicate installation must not shadow the other host's instance.
    for peer in [&a, &b] {
        peer.host
            .runtime
            .workspace
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .extensions
            .entry("sample".into())
            .or_default()
            .enabled = true;
        crate::extension_host::set_enabled(peer.host.clone(), "live", "sample", true)
            .await
            .unwrap();
    }
    let owner = origin.registry.authenticate(&token, now()).unwrap();
    let invitation = origin
        .registry
        .invite(&owner, [P::StudioView].into(), now())
        .unwrap();
    let viewer = origin
        .registry
        .pair(&invitation.code, "Viewer", "viewer", now())
        .unwrap()
        .token
        .unwrap();
    let duplicates = discover(&origin, &viewer, &a, &b).await;
    assert_eq!(duplicates.instances.len(), 2, "{duplicates:?}");
    let [left, right] = duplicates.instances.as_slice() else {
        unreachable!()
    };
    assert_ne!(left.host_id, right.host_id);
    assert_eq!(left.instance_id, right.instance_id);
    assert!(
        duplicates
            .instances
            .iter()
            .all(|i| i.operations.len() == 1 && i.operations[0].id == "actions")
    );
    let prior = duplicates
        .instances
        .iter()
        .find(|i| i.host_id == a.server_id())
        .unwrap();
    crate::extension_host::set_enabled(a.host.clone(), "live", "sample", true)
        .await
        .unwrap();
    let replacement = discover(&origin, &viewer, &a, &b).await;
    let next = replacement
        .instances
        .iter()
        .find(|i| i.host_id == a.server_id())
        .unwrap();
    assert_eq!(next.instance_id, prior.instance_id);
    assert_ne!(next.generation, prior.generation);
    assert!(
        replacement
            .resolve(
                &prior.host_id,
                &prior.instance_id,
                &prior.generation,
                &prior.operations[0],
                now()
            )
            .is_none()
    );
    for peer in [&a, &b] {
        crate::extension_host::set_enabled(peer.host.clone(), "live", "sample", false)
            .await
            .unwrap();
    }
    a.host.providers.suspend(&a.host).await;
    stop.cancel();
    for task in raft {
        task.await.unwrap();
    }
    anchor_task.abort();
}
