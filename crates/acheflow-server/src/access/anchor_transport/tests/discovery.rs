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
        manifest
            .capabilities
            .extend(["audience".into(), "reward".into()]);
        manifest.subscriptions.clear();
        manifest.supported_actions = Some(vec![]);
        json!([{"kind":"event","id":"audience.sample","schema_version":1,"capability":"audience.read"},{"kind":"event","id":"reward.redeemed","schema_version":1,"capability":"chat.read"}])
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

fn link_user(local: &Access, dir: &Directory, peer: &Access, token: &str) {
    let owner = local.registry.authenticate(&dir.owner(), now()).unwrap();
    let actor = peer.registry.authenticate(token, now()).unwrap();
    local
        .registry
        .link(
            &owner,
            registry::links::Link {
                server_id: actor.server_id,
                user_id: actor.user.id,
                project_id: test_project(),
                local_user: Some(owner.user.id.clone()),
            },
            now(),
        )
        .unwrap();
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
    network(Case::Discovery).await
}

#[tokio::test]
async fn routed_wasm_event_survives_leader_handoff() {
    network(Case::Chat).await
}

mod reward;
enum Case {
    Discovery,
    Chat,
    Reward,
}

#[tokio::test]
async fn reward_runs_wasm_device_and_scene_independently() {
    network(Case::Reward).await
}

async fn network(case: Case) {
    let ([(_dir, _anchor), (ad, a), (bd, b), (od, origin)], anchor_task) =
        workspace_network().await;
    let stop = tokio_util::sync::CancellationToken::new();
    let voters = [stop.child_token(), stop.child_token()];
    let raft = [0, 1].map(|i| {
        tokio::spawn(workspace_quorum::sync(
            [&a, &b][i].clone(),
            voters[i].clone(),
        ))
    });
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
        grants: grants.iter().cloned().chain([reward::grant()]).collect(),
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
    if !matches!(case, Case::Discovery) {
        if matches!(case, Case::Reward) {
            reward::exercise(&a, &b, &ad, &bd, &first).await;
        } else {
            exercise_routes(&a, &b, &ad, &bd, &first, &voters).await;
        }
        stop.cancel();
        for task in raft {
            task.await.unwrap();
        }
        for peer in [&a, &b] {
            peer.host.providers.suspend(&peer.host).await;
        }
        anchor_task.abort();
        return;
    }
    let app = origin.protect(origin.routes());
    let mut previous = None;
    for _ in 0..2 {
        let target = json!({"workspace_id":"live","project_id":test_project()});
        let response = tokio::select! {
            result = request(&app, Method::POST, jobs::HOSTS, target, Some(&token)) => result,
            _ = async { loop {
                for peer in [&a, &b, &origin] { poll_inbox(peer).await; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }} => unreachable!(),
        };
        assert_eq!(response.status(), 200);
        let rows = read(response).await;
        let mut identities = vec![];
        for (peer, provider) in [(&a, "alpha"), (&b, "beta")] {
            let row = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["owner"] == peer.server_id())
                .unwrap();
            let job = row["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|j| {
                    j["id"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("collection/{provider}/"))
                })
                .unwrap();
            identities.push((job["id"].clone(), job["generation"].clone()));
        }
        if let Some(old) = previous.replace(identities.clone()) {
            assert_eq!(old, identities);
        }
    }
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
    assert!(
        discover(&origin, &viewer, &a, &b)
            .await
            .instances
            .is_empty()
    );
    link_user(&a, &ad, &origin, &viewer);
    link_user(&b, &bd, &origin, &viewer);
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
async fn exercise_routes(
    a: &Arc<Access>,
    b: &Arc<Access>,
    ad: &Directory,
    bd: &Directory,
    page: &Snapshot,
    voters: &[tokio_util::sync::CancellationToken; 2],
) {
    use crate::access::{remote_chat, routing};
    use acheflow_extension_api::client_execution::InstructionState;
    let (leader, dir, successor, next_dir) = if workspace_quorum::writable(a) == Some(true) {
        (a, ad, b, bd)
    } else {
        (b, bd, a, ad)
    };
    let token = dir.owner();
    let app = leader.protect(leader.routes());
    let endpoint = |provider: &str, op: &str| {
        let i = page
            .instances
            .iter()
            .find(|i| i.extension_id == provider)
            .unwrap();
        json!({"host_id":i.host_id,"instance_id":i.instance_id,"generation":i.generation,"operation":i.operations.iter().find(|d|d.id==op).unwrap()})
    };
    let mut input = json!({"subscription":{"stream":{"workspace_id":"live","project_id":test_project(),"origin":endpoint("beta","audience.sample")}}});
    let post = |body| request(&app, Method::POST, routing::PATH, body, Some(&token));
    let poll = async {
        loop {
            for peer in [a, b] {
                poll_inbox(peer).await;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    };
    let run = async {
        for peer in [a, b, leader] {
            remote_chat::refresh(peer).await;
        }
        let mut wrong = input.clone();
        wrong["subscription"]["stream"]["project_id"] = json!("b".repeat(64));
        assert_eq!(post(wrong).await.status(), 403);
        let mut stale = input.clone();
        stale["subscription"]["stream"]["origin"]["generation"] = json!("revoked");
        assert_eq!(post(stale).await.status(), 403);
        let action = json!({"id":"rule","action_id":"send","target":endpoint("alpha","chat.send"),"text":"Observed"});
        let mut echo = input.clone();
        echo["subscription"]["stream"]["origin"] = endpoint("alpha", "chat.message");
        echo["rule"] = action.clone();
        assert_eq!(post(echo).await.status(), 403);
        let response = post(input.clone()).await;
        assert_eq!(response.status(), 200);
        let page = read(response).await;
        input["subscription"]["cursor"] = page["page"]["cursor"].clone();
        input["rule"] = action;
        let rules = |body| request(&app, Method::POST, jobs::RULES, body, Some(&token));
        let launch = json!({"action":"start","poll":input});
        let started = rules(launch.clone()).await;
        assert_eq!(started.status(), 200);
        let job = read(started).await;
        assert_eq!(rules(launch).await.status(), 409);
        let target = json!({"workspace_id":"live","project_id":test_project()});
        let stop = |generation: Value| json!({"action":"stop","target":target,"id":job["id"],"generation":generation});
        assert_eq!(rules(stop(json!("stale"))).await.status(), 409);
        loop {
            let state =
                read(request(&app, Method::POST, jobs::PATH, target.clone(), Some(&token)).await)
                    .await;
            if state["jobs"].as_array().unwrap().iter().any(|entry| {
                entry["generation"] == job["generation"] && entry["health"] == "running"
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(rules(stop(job["generation"].clone())).await.status(), 200);
        let first = loop {
            let reply = post(input.clone()).await;
            assert_eq!(reply.status(), 200);
            let result = read(reply).await;
            if !result["commands"][0].is_null() {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(first["page"]["events"][0]["payload"]["concurrent"], 7);
        let retry = read(post(input.clone()).await).await;
        assert_eq!(first["commands"][0]["id"], retry["commands"][0]["id"]);
        // The second action belongs to a different device. Revoke its grant
        // after admission but before the leader hands anything to the worker.
        let owner = leader.registry.authenticate(&token, now()).unwrap();
        let pair = |permissions, name: &str| {
            let invite = leader.registry.invite(&owner, permissions, now()).unwrap();
            leader
                .registry
                .pair(&invite.code, name, name, now())
                .unwrap()
                .token
                .unwrap()
        };
        let viewer = pair([P::InteractiveView].into(), "viewer");
        assert_eq!(
            request(
                &app,
                Method::POST,
                routing::PATH,
                input.clone(),
                Some(&viewer)
            )
            .await
            .status(),
            403
        );
        let operator = pair(
            [P::InteractiveView, P::InteractiveManage, P::ServerChatSend].into(),
            "operator",
        );
        link_user(successor, next_dir, leader, &operator);
        let mut second = input.clone();
        second["rule"]["action_id"] = json!("withdrawn");
        let admitted = request(&app, Method::POST, routing::PATH, second, Some(&operator)).await;
        assert_eq!(admitted.status(), 200);
        let withdrawn = read(admitted).await;
        let device = leader
            .registry
            .authenticate(&operator, now())
            .unwrap()
            .device;
        leader.registry.revoke(&owner, &device.id, now()).unwrap();
        for _ in 0..5 {
            for peer in [leader, a, b] {
                remote_chat::refresh(peer).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let query = json!({
          "workspace_id":"live",
          "project_id":test_project(),
          "delivery_id":first["commands"][0]["delivery_id"]
        });
        let receipt = read(
            request(
                &app,
                Method::POST,
                routing::RECEIPT,
                query.clone(),
                Some(&token),
            )
            .await,
        )
        .await;
        assert_eq!(receipt["outcome"]["state"], "sent", "{receipt}");
        let mut rejected = query.clone();
        rejected["delivery_id"] = withdrawn["commands"][0]["delivery_id"].clone();
        let revoked =
            read(request(&app, Method::POST, routing::RECEIPT, rejected, Some(&token)).await).await;
        assert_eq!(revoked["outcome"]["state"], "rejected", "{revoked}");
        let next = successor.protect(successor.routes());
        let next_token = next_dir.owner();
        assert_ne!(
            request(
                &next,
                Method::POST,
                routing::PATH,
                input.clone(),
                Some(&next_token)
            )
            .await
            .status(),
            200
        );
        let revision = workspace_quorum::current_voters(leader).unwrap().1.revision;
        workspace_quorum::transfer_leadership(
            leader,
            "live",
            acheflow_media_api::server_membership::TransferWorkspaceLeadership {
                expected_revision: revision,
                server_id: successor.server_id(),
            },
        )
        .await
        .unwrap();
        assert_ne!(post(input.clone()).await.status(), 200);
        let saved = workspace_quorum::chat_dispatch(successor, "live")
            .await
            .unwrap();
        let checkpoint = &saved.checkpoints["rule/rule"];
        assert_eq!(checkpoint.generation, job["generation"]);
        assert_eq!(checkpoint.owner, leader.server_id());
        assert!(checkpoint.term < saved.scope.1);
        assert!(
            workspace_quorum::checkpoint(
                leader,
                &acheflow_media_api::server_workspace::ProjectTarget {
                    workspace_id: "live".into(),
                    project_id: test_project()
                },
                &saved.scope.0,
                "rule/rule",
                Some(checkpoint.clone()),
                checkpoint.clone()
            )
            .await
            .is_err()
        );
        let recovered = read(
            request(
                &next,
                Method::POST,
                routing::RECEIPT,
                query,
                Some(&next_token),
            )
            .await,
        )
        .await;
        assert_eq!(receipt, recovered);
        let replay = read(
            request(
                &next,
                Method::POST,
                routing::PATH,
                input.clone(),
                Some(&next_token),
            )
            .await,
        )
        .await;
        assert_eq!(replay["commands"][0]["outcome"], receipt["outcome"]);
        // Isolate the new leader from the second voter, leaving anchor
        // subscriptions reachable. A fresh action still requires ReadIndex.
        voters[usize::from(Arc::ptr_eq(leader, b))].cancel();
        while workspace_quorum::running(leader) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        input["rule"]["action_id"] = json!("isolated");
        let isolated = request(&next, Method::POST, routing::PATH, input, Some(&next_token)).await;
        assert_ne!(isolated.status(), 200);
        let instructions = a
            .host
            .client_execution
            .lock()
            .unwrap()
            .instructions("live", now());
        assert_eq!(instructions.len(), 1, "{instructions:?}");
        assert_eq!(instructions[0].state, InstructionState::Sent);
    };
    tokio::select! {_=run=>{},_=poll=>unreachable!(),_=tokio::time::sleep(Duration::from_secs(32))=>panic!("route timed out")}
}

#[tokio::test]
async fn media_owner_survives_election_and_stale_release() {
    use workspace_quorum::media::{Record, replace, serve};
    let (members, anchor) = workspace_network().await;
    let a = &members[1].1;
    let b = &members[2].1;
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = [a, b].map(|p| tokio::spawn(workspace_quorum::sync(p.clone(), stop.clone())));
    let target = acheflow_media_api::server_workspace::ProjectTarget {
        workspace_id: "live".into(),
        project_id: test_project(),
    };
    let render = || ["render/horizontal".to_owned()].into();
    let relay = || ["relay/rtmp/1935".to_owned()].into();
    let (leader, peer, first) = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            for (p, q) in [(a, b), (b, a)] {
                if workspace_quorum::writable(p) == Some(true)
                    && let Ok(r) = replace(p, &target, render()).await
                {
                    return (p, q, r);
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let pollers = [a, b].map(|p| {
        let p = p.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            while !stop.is_cancelled() {
                poll_inbox(&p).await;
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
    });
    assert!(first.revision > 0);
    replace(peer, &target, relay()).await.unwrap();
    assert_eq!(replace(peer, &target, render()).await.unwrap_err().0, 409);
    let revision = workspace_quorum::current_voters(leader).unwrap().1.revision;
    workspace_quorum::transfer_leadership(
        leader,
        "live",
        acheflow_media_api::server_membership::TransferWorkspaceLeadership {
            expected_revision: revision,
            server_id: peer.server_id(),
        },
    )
    .await
    .unwrap();
    assert_eq!(replace(peer, &target, render()).await.unwrap_err().0, 409);
    let recovered = replace(leader, &target, render()).await.unwrap();
    assert!(recovered.revision > first.revision);
    assert_eq!(
        serve(
            peer,
            "live",
            &leader.server_id(),
            test_project(),
            Some(Record {
                revision: first.revision,
                jobs: Default::default()
            })
        )
        .await
        .unwrap_err()
        .0,
        409
    );
    assert_eq!(replace(peer, &target, render()).await.unwrap_err().0, 409);
    replace(leader, &target, Default::default()).await.unwrap();
    replace(peer, &target, render()).await.unwrap();
    assert_eq!(replace(leader, &target, render()).await.unwrap_err().0, 409);
    // Exercise the real render path against the same persisted records.
    use acheflow_media_api::{
        live::{ControlRequest, StartRequest},
        workspace::{Orientation, Resolution},
    };
    let start = |p: &Arc<Access>| {
        let runtime = p.host.runtime.clone();
        let mut workspace = runtime.saved_state().1.unwrap();
        workspace.horizontal.base = Resolution {
            width: 320,
            height: 240,
        };
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.set_active(Orientation::Horizontal, Some(scene));
        crate::live::start(
            axum::extract::State(runtime),
            axum::Json(StartRequest {
                workspace,
                formats: vec![Orientation::Horizontal],
                preview_only: true,
                output: None,
            }),
        )
    };
    let release = |p: &Arc<Access>| {
        crate::live::stop(
            axum::extract::State(p.host.runtime.clone()),
            axum::Json(ControlRequest {
                workspace_id: "live".into(),
                project_id: test_project(),
            }),
        )
    };
    assert_eq!(start(peer).await.unwrap().0.formats.len(), 1);
    assert_eq!(start(leader).await.unwrap_err().0, StatusCode::CONFLICT);
    assert!(leader.host.runtime.formats.lock().await.is_empty());
    assert!(release(peer).await.unwrap().0.formats.is_empty());
    assert_eq!(start(leader).await.unwrap().0.formats.len(), 1);
    assert_eq!(start(peer).await.unwrap_err().0, StatusCode::CONFLICT);
    // The coordinator also carries the only anchor. Losing it partitions
    // both voters. The existing render must outlive the lost majority.
    let identity = || async {
        let jobs = jobs::snapshot(leader, &target).await;
        jobs.into_iter()
            .map(|j| (j.id, j.generation))
            .collect::<Vec<_>>()
    };
    let before = identity().await;
    assert!(!before.is_empty());
    let current = || async { leader.host.runtime.status().await.formats.remove(0) };
    let mark = current().await;
    let endpoint = leader.registry.upstream().unwrap().endpoint;
    anchor.abort();
    let _ = anchor.await;
    server_membership::refresh(leader).await;
    assert!(replace(peer, &target, relay()).await.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let during = current().await;
    assert!(during.frames > mark.frames && during.time_seconds > mark.time_seconds);
    assert_eq!(identity().await, before);
    let listener = TcpListener::bind(endpoint.strip_prefix("http://").unwrap())
        .await
        .unwrap();
    let coordinator = &members[0].1;
    let router = coordinator.protect(coordinator.routes());
    let anchor = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for member in [leader, peer] {
        server_membership::refresh(member).await;
    }
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if replace(peer, &target, relay()).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(identity().await, before);
    assert!(current().await.frames > during.frames);
    assert!(release(leader).await.unwrap().0.formats.is_empty());
    stop.cancel();
    for task in tasks.into_iter().chain(pollers) {
        task.await.unwrap();
    }
    anchor.abort();
}
