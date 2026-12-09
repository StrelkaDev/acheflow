use super::probes::{PROBE, poll_inbox};
use super::*;
use crate::access::tests::Directory;
use acheflow_media_api::server_membership::{ServerJoinRequest, ServerRole};
use axum::http::Request as HttpRequest;
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;

fn node(workspace: &str) -> (Directory, Arc<Access>, Router) {
    let dir = Directory::new();
    let (access, app) = open(&dir, workspace);
    (dir, access, app)
}

fn coordinator_with_network(workspace: &str, network: &str) -> (Directory, Arc<Access>, Router) {
    let (dir, access, app) = node(workspace);
    drop(app);
    drop(access);
    let mut catalog: Value = serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    catalog["server_membership"] = json!({
        "revision": 0, "peers": [], "invites": [], "network_id": network,
    });
    std::fs::write(dir.path(), serde_json::to_vec(&catalog).unwrap()).unwrap();
    let (access, app) = open(&dir, workspace);
    (dir, access, app)
}

fn open(dir: &Directory, workspace: &str) -> (Arc<Access>, Router) {
    let (host, _) = crate::control::tests::host();
    *host.runtime.workspace.write().unwrap() = Some(acheflow_media_api::workspace::Workspace {
        id: workspace.into(),
        ..Default::default()
    });
    let access = Access::open(dir.path(), host).unwrap();
    let app = access.protect(access.routes());
    (access, app)
}

async fn join(
    coordinator: &Access,
    owner: &acheflow_media_api::access::Session,
    url: &str,
    dir: &Directory,
    peer: &Access,
) {
    let local = peer.registry.authenticate(&dir.owner(), now()).unwrap();
    let link = peer
        .registry
        .prepare_upstream(&local, url.to_owned(), now())
        .unwrap();
    let invite = coordinator
        .registry
        .invite_server(owner, ServerRole::Live, now())
        .unwrap();
    coordinator
        .registry
        .join_server(
            ServerJoinRequest {
                code: invite.code,
                server_id: peer.server_id(),
                name: "Member".into(),
            },
            Some(&link.token),
            now(),
        )
        .unwrap();
    server_membership::refresh(peer).await;
}

async fn serve(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (
        url,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> Response {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("host", "localhost")
        .header("x-acheflow-request", "1");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    app.clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn read(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn outbound_only_members_exchange_authenticated_probes_through_another_workspace_anchor() {
    let (coordinator_dir, coordinator, coordinator_app) = node("coord-workspace");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, sender_app) = node("stream-workspace");
    let (recipient_dir, recipient, recipient_app) = node("stream-workspace");
    let (coordinator_url, coordinator_task) = serve(coordinator_app.clone()).await;
    let (anchor_url, anchor_task) = serve(anchor_app.clone()).await;
    let owner = coordinator
        .registry
        .authenticate(&coordinator_dir.owner(), now())
        .unwrap();

    for (dir, peer) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&recipient_dir, &recipient),
    ] {
        join(&coordinator, &owner, &coordinator_url, dir, peer).await;
    }
    coordinator
        .registry
        .set_server_anchor(
            &owner,
            &coordinator.server_id(),
            Some(&format!("{coordinator_url}/offline")),
            now(),
        )
        .unwrap();
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();

    for peer in [&anchor, &sender, &recipient] {
        server_membership::refresh(peer).await;
    }
    for peer in [&sender, &recipient, &anchor, &sender, &recipient] {
        refresh(peer).await;
    }

    let forged_workspace = json!({
        "workspace_id":"anchor-workspace",
        "keys":sender.anchor_transport.identity.keys,
    });
    let upstream = sender.registry.upstream().unwrap();
    assert_eq!(
        request(
            &coordinator_app,
            Method::POST,
            CREDENTIALS,
            forged_workspace.clone(),
            Some(&upstream.token)
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    assert_eq!(
        request(
            &coordinator_app,
            Method::POST,
            CREDENTIALS,
            forged_workspace,
            Some(&coordinator_dir.owner())
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED,
    );

    let response = request(
        &sender_app,
        Method::POST,
        PROBES,
        json!({"server_id":recipient.server_id()}),
        Some(&sender_dir.owner()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let queued = read(response).await;
    assert_eq!(queued["anchor_id"], anchor.server_id());

    let envelope = anchor
        .anchor_transport
        .mailbox
        .lock()
        .unwrap()
        .packets
        .front()
        .unwrap()
        .clone();
    assert!(anchor.anchor_transport.identity.open(&envelope).is_err());
    assert_eq!(
        recipient.anchor_transport.identity.open(&envelope).unwrap(),
        PROBE
    );
    let mut corrupt = envelope.clone();
    corrupt.ciphertext[0] ^= 1;
    let damaged = request(&anchor_app, Method::POST, SUBMIT, json!(corrupt), None).await;
    assert_eq!(damaged.status(), StatusCode::BAD_REQUEST);
    let rejected = request(
        &sender_app,
        Method::POST,
        PROBES,
        json!({"server_id":anchor.server_id()}),
        Some(&sender_dir.owner()),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);

    let mut forged = recipient
        .anchor_transport
        .identity
        .poll(anchor.server_id(), envelope.recipient.clone(), Vec::new())
        .unwrap();
    forged.anchor_id = coordinator.server_id();
    assert_eq!(
        request(&anchor_app, Method::POST, POLL, json!(forged), None)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    let retry = || request(&anchor_app, Method::POST, SUBMIT, json!(envelope), None);
    assert_eq!(retry().await.status(), StatusCode::ACCEPTED);
    assert_eq!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .len(),
        1
    );
    poll_inbox(&recipient).await;
    assert!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .is_empty()
    );
    assert_eq!(retry().await.status(), StatusCode::ACCEPTED);
    assert!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .is_empty()
    );

    let received = read(
        request(
            &recipient_app,
            Method::GET,
            PROBES,
            json!(null),
            Some(&recipient_dir.owner()),
        )
        .await,
    )
    .await;
    assert_eq!(received.as_array().unwrap().len(), 1);
    assert_eq!(received[0]["id"], queued["id"]);
    assert_eq!(received[0]["sender_id"], sender.server_id());

    let response = request(
        &sender_app,
        Method::POST,
        PROBES,
        json!({"server_id":recipient.server_id()}),
        Some(&sender_dir.owner()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    {
        let mut current = recipient.host.runtime.workspace.write().unwrap();
        current.as_mut().unwrap().id = "other-workspace".into();
    }
    poll_inbox(&recipient).await;
    assert_eq!(
        recipient
            .anchor_transport
            .received_probes
            .lock()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .len(),
        1
    );

    assert!(
        crypto::verify_packet(
            &coordinator.anchor_transport.identity.keys.signing,
            &envelope,
            &coordinator.server_id(),
            envelope.header.expires_at_ms,
        )
        .is_err()
    );
    coordinator
        .registry
        .revoke_server(&owner, &sender.server_id(), now())
        .unwrap();
    server_membership::refresh(&anchor).await;
    refresh(&anchor).await;
    assert_eq!(retry().await.status(), StatusCode::CONFLICT);

    coordinator_task.abort();
    anchor_task.abort();
}

#[tokio::test]
async fn team_chat_uses_anchors_across_restarts_and_keeps_coordinator_history_readable() {
    const WORKSPACE: &str = "stream-workspace";
    const CHAT: &str = "/api/project-team-chat";
    const CURRENT: &str = "/api/project-events?workspace_id=stream-workspace&kind=team_chat";
    const ARCHIVE: &str = "/api/project-team-chat/history?workspace_id=stream-workspace";

    let network = "ef".repeat(16);
    let (coordinator_dir, coordinator, coordinator_app) =
        coordinator_with_network(WORKSPACE, &network);
    assert_ne!(coordinator.server_id(), network);
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, sender_app) = node(WORKSPACE);
    let (recipient_dir, recipient, recipient_app) = node(WORKSPACE);
    let serving = Arc::new(std::sync::RwLock::new(coordinator_app.clone()));
    let transport = Router::new().fallback({
        let serving = serving.clone();
        move |request: Request| {
            let router = serving.read().unwrap().clone();
            async move { router.oneshot(request).await.unwrap() }
        }
    });
    let (coordinator_url, coordinator_task) = serve(transport).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let coordinator_owner = coordinator_dir.owner();
    let sender_owner = sender_dir.owner();
    let recipient_owner = recipient_dir.owner();
    let owner = coordinator
        .registry
        .authenticate(&coordinator_owner, now())
        .unwrap();
    let origin = sender.server_id();

    assert_eq!(
        request(
            &coordinator_app,
            Method::POST,
            CHAT,
            json!({"workspace_id":WORKSPACE,"id":"older-message","text":"Earlier message"}),
            Some(&coordinator_owner)
        )
        .await
        .status(),
        StatusCode::OK,
    );
    for (dir, peer) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&recipient_dir, &recipient),
    ] {
        join(&coordinator, &owner, &coordinator_url, dir, peer).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    coordinator
        .registry
        .set_server_anchor(
            &owner,
            &coordinator.server_id(),
            Some(&format!("{coordinator_url}/offline")),
            now(),
        )
        .unwrap();
    for peer in [&anchor, &sender, &recipient] {
        server_membership::refresh(peer).await;
    }
    let page = read(
        request(
            &sender_app,
            Method::GET,
            CURRENT,
            json!(null),
            Some(&sender_owner),
        )
        .await,
    )
    .await;
    assert_eq!(page["coordinator_team_history"], true);
    let archive = read(
        request(
            &sender_app,
            Method::GET,
            ARCHIVE,
            json!(null),
            Some(&sender_owner),
        )
        .await,
    )
    .await;
    assert_eq!(
        archive["records"][0]["input"]["event"]["message"]["id"],
        "older-message"
    );

    coordinator
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .id = "coordinator-workspace".into();
    for peer in [&anchor, &sender, &recipient] {
        server_membership::refresh(peer).await;
    }
    for peer in [&sender, &recipient, &anchor, &sender, &recipient] {
        refresh(peer).await;
    }
    let message =
        json!({"workspace_id":WORKSPACE,"id":"anchor-team-message","text":"Audio is ready."});
    for _ in 0..2 {
        assert_eq!(
            request(
                &sender_app,
                Method::POST,
                CHAT,
                message.clone(),
                Some(&sender_owner)
            )
            .await
            .status(),
            StatusCode::ACCEPTED,
        );
    }
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        1
    );
    journal::flush(&sender).await;
    let trust = sender.anchor_transport.trust(&sender).unwrap();
    assert_eq!(trust.roster.network_id(), network);
    assert_eq!(trust.members[&origin].claims.network_id, network);
    assert_eq!(coordinator.server_id(), trust.roster.coordinator_id);

    assert_eq!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .len(),
        1
    );
    poll_inbox(&recipient).await;

    let first = read(
        request(
            &recipient_app,
            Method::GET,
            CURRENT,
            json!(null),
            Some(&recipient_owner),
        )
        .await,
    )
    .await;
    assert_eq!(first["coordinator_team_history"], false);
    assert_eq!(first["records"].as_array().unwrap().len(), 1);
    assert_eq!(first["records"][0]["server_id"], origin);
    assert_eq!(
        first["records"][0]["input"]["event"]["message"]["text"],
        "Audio is ready."
    );

    // Restart the issuer and both members before the sender consumes the receipt.
    // The sender must reload and reseal its outbox under the same network ID.
    let old_issuer = trust.issuer;
    let old_grant = trust.members[&origin].clone();
    *serving.write().unwrap() = Router::new();
    drop(coordinator_app);
    drop(coordinator);
    let (_coordinator, replacement) = open(&coordinator_dir, "coordinator-workspace");
    *serving.write().unwrap() = replacement;
    drop(sender_app);
    drop(sender);
    drop(recipient_app);
    drop(recipient);
    let (sender, sender_app) = open(&sender_dir, WORKSPACE);
    let (recipient, recipient_app) = open(&recipient_dir, WORKSPACE);
    for peer in [&sender, &recipient, &anchor] {
        server_membership::refresh(peer).await;
    }
    server_membership::refresh(&sender).await;
    for peer in [&sender, &recipient, &anchor, &sender, &recipient] {
        refresh(peer).await;
    }
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        1
    );
    let recovered_trust = sender.anchor_transport.trust(&sender).unwrap();
    assert_eq!(recovered_trust.roster.network_id(), network);
    assert_ne!(recovered_trust.issuer, old_issuer);
    assert!(crypto::verify_proof(&recovered_trust.issuer, &old_grant, &network, now()).is_err());
    journal::flush(&sender).await;
    poll_inbox(&recipient).await;
    poll_inbox(&sender).await;
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );

    assert_eq!(
        request(
            &sender_app,
            Method::POST,
            CHAT,
            message.clone(),
            Some(&sender_owner)
        )
        .await
        .status(),
        StatusCode::ACCEPTED,
    );
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );
    let latest = read(
        request(
            &recipient_app,
            Method::GET,
            CURRENT,
            json!(null),
            Some(&recipient_owner),
        )
        .await,
    )
    .await;
    assert_eq!(first["records"], latest["records"]);

    let late = json!({"workspace_id":WORKSPACE,"id":"late-team-message","text":"Still the same workspace?"});
    assert_eq!(
        request(&sender_app, Method::POST, CHAT, late, Some(&sender_owner))
            .await
            .status(),
        StatusCode::ACCEPTED,
    );
    journal::flush(&sender).await;
    recipient
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .id = "elsewhere".into();
    poll_inbox(&recipient).await;
    poll_inbox(&sender).await;
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        1
    );
    recipient
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .id = WORKSPACE.into();
    let after_switch = read(
        request(
            &recipient_app,
            Method::GET,
            CURRENT,
            json!(null),
            Some(&recipient_owner),
        )
        .await,
    )
    .await;
    assert_eq!(first["records"], after_switch["records"]);

    coordinator_task.abort();
    anchor_task.abort();
}

#[tokio::test]
async fn configured_anchor_takes_priority_over_the_network_coordinator_fallback() {
    let (coordinator_dir, coordinator, coordinator_app) = node("coord-workspace");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, sender_app) = node("stream-workspace");
    let (recipient_dir, recipient, recipient_app) = node("stream-workspace");
    use std::sync::atomic::{AtomicBool, Ordering};
    let (coordinator_url, coordinator_task) = serve(coordinator_app.clone()).await;
    let anchor_available = Arc::new(AtomicBool::new(true));
    let gated_app = anchor_app.layer(middleware::from_fn({
        let available = anchor_available.clone();
        move |request: Request, next: Next| {
            let ready = available.load(Ordering::Acquire);
            async move {
                if ready {
                    next.run(request).await
                } else {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                }
            }
        }
    }));
    let (anchor_url, anchor_task) = serve(gated_app).await;
    let owner = coordinator
        .registry
        .authenticate(&coordinator_dir.owner(), now())
        .unwrap();
    let sender_owner = sender_dir.owner();
    let recipient_owner = recipient_dir.owner();

    for (dir, peer) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&recipient_dir, &recipient),
    ] {
        join(&coordinator, &owner, &coordinator_url, dir, peer).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    for peer in [&anchor, &sender, &recipient] {
        server_membership::refresh(peer).await;
    }
    for peer in [&sender, &recipient, &anchor, &sender, &recipient] {
        refresh(peer).await;
    }
    let probe = || {
        request(
            &sender_app,
            Method::POST,
            PROBES,
            json!({"server_id":recipient.server_id()}),
            Some(&sender_owner),
        )
    };
    let response = probe().await;
    assert_eq!(response.status(), StatusCode::OK);
    let primary = read(response).await;
    assert_eq!(primary["anchor_id"], anchor.server_id());
    assert!(
        coordinator
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .is_empty()
    );
    poll_inbox(&recipient).await;

    anchor_available.store(false, Ordering::Release);

    let response = probe().await;
    assert_eq!(response.status(), StatusCode::OK);
    let fallback = read(response).await;
    assert_eq!(fallback["anchor_id"], coordinator.server_id());
    assert_eq!(
        coordinator
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .len(),
        1
    );
    poll_inbox(&recipient).await;
    assert!(
        coordinator
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .is_empty()
    );
    let received = read(
        request(
            &recipient_app,
            Method::GET,
            PROBES,
            json!(null),
            Some(&recipient_owner),
        )
        .await,
    )
    .await;
    assert_eq!(received.as_array().unwrap().len(), 2);
    assert!(
        received
            .as_array()
            .unwrap()
            .iter()
            .any(|probe| probe["id"] == primary["id"])
    );
    assert!(
        received
            .as_array()
            .unwrap()
            .iter()
            .any(|probe| probe["id"] == fallback["id"])
    );
    coordinator
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .id = "stream-workspace".into();
    refresh(&coordinator).await;
    refresh(&sender).await;
    let local_probe = request(
        &sender_app,
        Method::POST,
        PROBES,
        json!({"server_id":coordinator.server_id()}),
        Some(&sender_owner),
    )
    .await;
    assert_eq!(local_probe.status(), StatusCode::OK);
    let local_probe = read(local_probe).await;
    assert_eq!(local_probe["anchor_id"], coordinator.server_id());
    poll_inbox(&coordinator).await;
    let local_packets = read(
        request(
            &coordinator_app,
            Method::GET,
            PROBES,
            json!(null),
            Some(&coordinator_dir.owner()),
        )
        .await,
    )
    .await;
    assert_eq!(local_packets[0]["id"], local_probe["id"]);
    assert!(
        coordinator
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .is_empty()
    );

    anchor_available.store(true, Ordering::Release);
    let restored = probe().await;
    assert_eq!(restored.status(), StatusCode::OK);
    assert_eq!(read(restored).await["anchor_id"], anchor.server_id());

    anchor_task.abort();
    coordinator_task.abort();
}

#[tokio::test]
async fn project_observations_follow_the_workspace_and_retry_without_duplicate_records() {
    use acheflow_media_api::{
        project_events::{EventInput, EventPage, RunTransition, ProjectEvent},
        relay::RelayInput,
        workspace::Orientation,
    };

    const WORKSPACE: &str = "stream-workspace";
    const CURRENT: &str = "/api/project-events?workspace_id=stream-workspace";
    const ARCHIVE: &str = "/api/project-events/coordinator-history?workspace_id=stream-workspace";
    let (coordinator_dir, coordinator, coordinator_app) = node(WORKSPACE);
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, _) = node(WORKSPACE);
    let (recipient_dir, recipient, recipient_app) = node(WORKSPACE);
    let owner = coordinator
        .registry
        .authenticate(&coordinator_dir.owner(), now())
        .unwrap();
    let (coordinator_url, coordinator_task) = serve(coordinator_app).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let network = coordinator.server_id();
    let origin = sender.server_id();
    let recipient_token = recipient_dir.owner();
    let interaction = |id: &str| {
        json!({
            "type":"interaction", "event_id":id, "interaction_id":"lights", "outcome":"completed"
        })
    };
    let event = |event: Value| {
        serde_json::from_value::<EventInput>(json!({
            "source":"fixture-provider", "occurred_at_ms":1, "event":event
        }))
        .unwrap()
    };
    coordinator.queue_project_event(WORKSPACE, event(interaction("legacy")));
    super::super::project_events::flush(&coordinator).await;

    for (dir, peer) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&recipient_dir, &recipient),
    ] {
        join(&coordinator, &owner, &coordinator_url, dir, peer).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    for peer in [&anchor, &recipient, &sender] {
        server_membership::refresh(peer).await;
    }
    let read_page = |app: Router, path: &'static str| {
        let token = recipient_token.clone();
        async move {
            let response = request(&app, Method::GET, path, json!(null), Some(&token)).await;
            assert_eq!(response.status(), StatusCode::OK);
            serde_json::from_value::<EventPage>(read(response).await).unwrap()
        }
    };
    let page = read_page(recipient_app.clone(), CURRENT).await;
    assert!(page.coordinator_event_history);
    assert!(page.records.is_empty());
    assert_eq!(
        read_page(recipient_app.clone(), ARCHIVE)
            .await
            .records
            .len(),
        1
    );
    let switch = |access: &Access, id: &str| {
        access
            .host
            .runtime
            .workspace
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = id.into();
    };
    switch(&coordinator, "coordinator-workspace");
    for peer in [&anchor, &recipient, &sender] {
        server_membership::refresh(peer).await;
    }
    for peer in [&recipient, &sender, &anchor, &recipient] {
        refresh(peer).await;
    }

    let large_message = "\0".repeat(8192);
    let inputs = [
        event(json!({
            "type":"interaction_requested", "event_id":"observed", "interaction_id":"lights"
        })),
        event(interaction("observed")),
        event(json!({"type":"donation", "donation":{
            "id":"donation", "channel_id":"channel", "display_name":"Viewer", "amount_minor":100,
            "currency":"EUR", "message":large_message, "occurred_at_ms":1
        }})),
        event(json!({"type":"poll", "update":{
            "event_id":"poll-update", "poll_id":1, "channel_id":"channel", "external_id":null,
            "question":"Clip?", "options":["Yes","No"], "state":"completed", "votes":[7,4]
        }})),
    ];
    for input in &inputs {
        sender.queue_project_event(WORKSPACE, input.clone());
    }
    let staged = sender.registry.staged_project_events(WORKSPACE, &network).unwrap();
    assert_eq!(staged.len(), inputs.len());
    drop(sender);
    let (sender, _) = open(&sender_dir, "another-workspace");
    super::super::project_events::flush(&sender).await;
    assert!(sender.registry.pending_deliveries(WORKSPACE, &network).unwrap().is_empty());
    let restored = sender.registry.staged_project_events(WORKSPACE, &network).unwrap();
    assert!(staged.iter().zip(&restored).all(|(before, after)| before.ticket == after.ticket));
    assert_eq!(restored.len(), staged.len());
    switch(&sender, WORKSPACE);
    server_membership::refresh(&sender).await;
    for peer in [&recipient, &sender, &anchor, &recipient] {
        refresh(peer).await;
    }
    super::super::project_events::flush(&sender).await;
    assert!(sender.registry.staged_project_events(WORKSPACE, &network).unwrap().is_empty());
    let pending = sender
        .registry
        .pending_deliveries(WORKSPACE, &network)
        .unwrap();
    assert_eq!(pending.len(), inputs.len());
    assert!(
        pending
            .iter()
            .all(|delivery| delivery.recipients == [recipient.server_id()].into())
    );
    journal::flush(&sender).await;
    assert_eq!(
        anchor
            .anchor_transport
            .mailbox
            .lock()
            .unwrap()
            .packets
            .len(),
        inputs.len()
    );

    switch(&recipient, "another-workspace");
    poll_inbox(&recipient).await;
    switch(&recipient, WORKSPACE);
    assert!(
        read_page(recipient_app.clone(), CURRENT)
            .await
            .records
            .is_empty()
    );
    poll_inbox(&recipient).await;
    let first = read_page(recipient_app.clone(), CURRENT).await;
    assert_eq!(first.records.len(), inputs.len());
    for interaction in &inputs[..2] {
        assert!(first.records.iter().any(|record| &record.input == interaction));
    }
    assert!(
        first
            .records
            .iter()
            .all(|record| record.server_id == origin)
    );

    drop(sender);
    drop(recipient_app);
    drop(recipient);
    let (sender, _) = open(&sender_dir, WORKSPACE);
    let (recipient, recipient_app) = open(&recipient_dir, WORKSPACE);
    for peer in [&recipient, &sender] {
        server_membership::refresh(peer).await;
    }
    for peer in [&recipient, &sender, &anchor, &recipient] {
        refresh(peer).await;
    }
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        inputs.len()
    );
    journal::flush(&sender).await;
    poll_inbox(&recipient).await;
    poll_inbox(&sender).await;
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );
    let retried = read_page(recipient_app.clone(), CURRENT).await;
    assert_eq!(first.records, retried.records);

    let receipt = event(json!({
        "type":"client_execution", "event_id":"client-receipt", "action":"chat.send", "outcome":"unknown"
    }));
    let live_start = EventInput {
        source: "live".into(),
        occurred_at_ms: 2,
        event: ProjectEvent::LiveFormat {
            run_id: "format-run".into(),
            orientation: Orientation::Vertical,
            transition: RunTransition::Started,
        },
    };
    let relay_start = EventInput {
        source: "relay".into(),
        occurred_at_ms: 3,
        event: ProjectEvent::RelayRoute {
            run_id: "relay-run".into(), input: RelayInput::Rtmp, port: 1935,
            transition: RunTransition::Started,
        },
    };
    let correction = event(json!({"type":"donation_correction", "source_revision":1, "donation":{
        "id":"donation", "extension_id":"fixture-provider", "channel_id":"channel",
        "display_name":"Viewer", "amount_minor":110, "currency":"EUR", "message":"Corrected",
        "occurred_at_ms":1
    }}));
    for input in [&receipt, &live_start, &relay_start, &correction] {
        sender.queue_project_event(WORKSPACE, input.clone());
    }
    super::super::project_events::flush(&sender).await;
    journal::flush(&sender).await;
    poll_inbox(&recipient).await;
    let page = read_page(recipient_app, CURRENT).await;
    assert_eq!(page.records.len(), first.records.len() + 4);
    for input in [&receipt, &live_start, &relay_start, &correction] {
        assert!(page.records.iter().any(|record| &record.input == input && record.server_id == origin));
    }
    poll_inbox(&sender).await;

    sender.queue_project_event(WORKSPACE, event(interaction("after-observations")));
    super::super::project_events::flush(&sender).await;
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        1
    );
    coordinator
        .registry
        .revoke_server(&owner, &recipient.server_id(), now())
        .unwrap();
    server_membership::refresh(&sender).await;
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );
    drop(sender);
    let (sender, _) = open(&sender_dir, WORKSPACE);
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );

    anchor_task.abort();
    coordinator_task.abort();
}

#[tokio::test]
async fn planned_handoff_fences_the_old_coordinator_and_preserves_chat_delivery() {
    const WORKSPACE: &str = "stream-workspace";
    const CHAT: &str = "/api/project-team-chat";
    const CURRENT: &str = "/api/project-events?workspace_id=stream-workspace&kind=team_chat";
    use server_membership::HANDOFF_PATH;

    let (old_dir, old, old_app) = node("old-workspace");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, sender_app) = node(WORKSPACE);
    let (recipient_dir, recipient, recipient_app) = node(WORKSPACE);
    let (second_dir, second, second_app) = node("second-anchor-workspace");
    let (late_dir, late, _) = node("offline-workspace");
    let serving = Arc::new(std::sync::RwLock::new(old_app.clone()));
    let old_transport = Router::new().fallback({
        let serving = serving.clone();
        move |request: Request| {
            let router = serving.read().unwrap().clone();
            async move { router.oneshot(request).await.unwrap() }
        }
    });
    let (old_url, old_task) = serve(old_transport).await;
    let (anchor_url, anchor_task) = serve(anchor_app.clone()).await;
    let (second_url, second_task) = serve(second_app).await;
    let old_token = old_dir.owner();
    let admin = old.registry.authenticate(&old_token, now()).unwrap();
    let network = old.server_id();
    let successor = anchor.server_id();
    for (dir, peer) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&recipient_dir, &recipient),
        (&second_dir, &second),
        (&late_dir, &late),
    ] {
        join(&old, &admin, &old_url, dir, peer).await;
        server_membership::refresh(peer).await;
    }
    old.registry
        .set_server_anchor(&admin, &second.server_id(), Some(&second_url), now())
        .unwrap();
    let transfer = |revision| json!({"successor_id":successor,"expected_revision":revision});
    old.registry
        .set_server_anchor(
            &admin,
            &successor,
            Some(&format!("{anchor_url}/offline")),
            now(),
        )
        .unwrap();
    server_membership::refresh(&anchor).await;
    let invalid_revision = old.registry.server_roster(&admin, now()).unwrap().revision;
    assert_eq!(
        request(
            &old_app,
            Method::POST,
            HANDOFF_PATH,
            transfer(invalid_revision),
            Some(&old_token)
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    assert!(old.registry.anchor_roster().is_some());

    old.registry
        .set_server_anchor(&admin, &successor, Some(&anchor_url), now())
        .unwrap();
    let revision = old.registry.server_roster(&admin, now()).unwrap().revision;
    let prepared = old.registry.anchor_roster().unwrap();
    let quorum_keys = prepared.quorum_keys;
    let agreement_keys = prepared.quorum_agreement_keys;
    for peer in [&recipient, &sender, &anchor] {
        server_membership::refresh(peer).await;
    }
    for peer in [&sender, &recipient, &anchor, &sender] {
        refresh(peer).await;
    }
    let sender_token = sender_dir.owner();
    assert_eq!(
        request(
            &sender_app,
            Method::POST,
            CHAT,
            json!({"workspace_id":WORKSPACE,"id":"handoff-message","text":"Keep this queued"}),
            Some(&sender_token)
        )
        .await
        .status(),
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .len(),
        1
    );
    let original_credential = sender.registry.upstream().unwrap().token;
    assert_eq!(
        request(
            &old_app,
            Method::POST,
            HANDOFF_PATH,
            transfer(revision),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED,
    );
    let response = request(
        &old_app,
        Method::POST,
        HANDOFF_PATH,
        transfer(revision),
        Some(&old_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let handoff = read(response).await;
    assert_eq!(handoff["directory_revision"], revision + 1);
    assert_eq!(handoff["successor_id"], successor);
    assert!(old.registry.anchor_roster().is_none());

    *serving.write().unwrap() = Router::new();
    drop(old_app);
    drop(old);
    let (_old, old_app) = open(&old_dir, "old-workspace");
    *serving.write().unwrap() = old_app.clone();
    let repeated = request(
        &old_app,
        Method::POST,
        HANDOFF_PATH,
        transfer(revision),
        Some(&old_token),
    )
    .await;
    assert_eq!(repeated.status(), StatusCode::OK);
    assert_eq!(read(repeated).await, handoff);
    assert_eq!(
        request(
            &old_app,
            Method::POST,
            "/api/server-membership/invitations",
            json!({"role":"live"}),
            Some(&old_token)
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    server_membership::refresh(&sender).await;
    assert_eq!(sender.registry.upstream().unwrap().endpoint, old_url);
    server_membership::refresh(&anchor).await;
    assert!(anchor.registry.upstream().is_none());
    let activated = anchor.registry.anchor_roster().unwrap();
    assert_eq!(activated.network_id(), network);
    assert_eq!(activated.coordinator_id, successor);
    assert_eq!(activated.revision, revision + 1);
    assert_eq!(activated.quorum_keys[&successor], quorum_keys[&successor]);
    assert_eq!(
        activated.quorum_keys[&sender.server_id()],
        quorum_keys[&sender.server_id()]
    );
    assert!(!activated.quorum_keys.contains_key(&network));
    assert_eq!(
        activated.quorum_agreement_keys[&successor],
        agreement_keys[&successor]
    );
    assert_eq!(
        activated.quorum_agreement_keys[&sender.server_id()],
        agreement_keys[&sender.server_id()]
    );
    assert!(!activated.quorum_agreement_keys.contains_key(&network));

    for peer in [&sender, &recipient, &sender, &recipient] {
        server_membership::refresh(peer).await;
    }
    let switched = sender.registry.upstream().unwrap();
    assert_eq!(switched.endpoint, anchor_url);
    assert_eq!(switched.token, original_credential);
    assert_eq!(switched.roster.unwrap(), activated);
    assert!(sender.anchor_transport.trust(&sender).is_err());
    for peer in [&sender, &recipient, &anchor, &sender, &recipient] {
        refresh(peer).await;
    }
    journal::flush(&sender).await;
    poll_inbox(&recipient).await;
    poll_inbox(&sender).await;
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network)
            .unwrap()
            .is_empty()
    );
    let page = read(
        request(
            &recipient_app,
            Method::GET,
            CURRENT,
            json!(null),
            Some(&recipient_dir.owner()),
        )
        .await,
    )
    .await;
    assert_eq!(page["records"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["records"][0]["input"]["event"]["message"]["id"],
        "handoff-message"
    );
    server_membership::refresh(&second).await;
    server_membership::refresh(&second).await;
    let next_transfer = request(
        &anchor_app,
        Method::POST,
        HANDOFF_PATH,
        json!({"successor_id":second.server_id(),"expected_revision":activated.revision}),
        Some(&anchor_dir.owner()),
    )
    .await;
    assert_eq!(next_transfer.status(), StatusCode::OK);
    server_membership::refresh(&second).await;
    assert!(second.registry.upstream().is_none());

    let delayed_token = late.registry.upstream().unwrap().token;
    server_membership::refresh(&late).await;
    let caught_up = late.registry.upstream().unwrap();
    assert_eq!(caught_up.endpoint, second_url);
    assert_eq!(caught_up.token, delayed_token);
    let roster = caught_up.roster.unwrap();
    assert_eq!(roster.network_id(), network);
    assert_eq!(roster.coordinator_id, second.server_id());
    assert_eq!(roster.revision, activated.revision + 1);

    second_task.abort();
    anchor_task.abort();
    old_task.abort();
}

#[tokio::test]
async fn quorum_keys_are_pinned_to_members_and_survive_directory_outage() {
    use acheflow_media_api::server_membership::DirectoryAttestation;
    use server_membership::{DISCOVERY_PATH, QUORUM_KEYS_HEADER, QUORUM_PROOF_HEADER};

    let (coordinator_dir, coordinator, coordinator_app) = node("workspace");
    let (first_dir, first, _) = node("workspace");
    let (second_dir, second, _) = node("workspace");
    let (url, task) = serve(coordinator_app.clone()).await;
    let owner = coordinator
        .registry
        .authenticate(&coordinator_dir.owner(), now())
        .unwrap();
    join(&coordinator, &owner, &url, &first_dir, &first).await;
    join(&coordinator, &owner, &url, &second_dir, &second).await;
    let first_bearer = first.registry.upstream().unwrap().token;
    let second_bearer = second.registry.upstream().unwrap().token;
    let proof = first
        .registry
        .quorum_registration(&first_bearer)
        .unwrap()
        .unwrap();
    let alternate = second
        .registry
        .quorum_registration(&second_bearer)
        .unwrap()
        .unwrap();
    let announce = |proof: DirectoryAttestation, bearer: String| {
        let app = coordinator_app.clone();
        async move {
            let request = HttpRequest::builder()
                .method(Method::POST)
                .uri(DISCOVERY_PATH)
                .header("host", "localhost")
                .header("content-type", "application/json")
                .header("x-acheflow-request", "1")
                .header("authorization", format!("Bearer {bearer}"))
                .header(QUORUM_PROOF_HEADER, serde_json::to_string(&proof).unwrap())
                .body(Body::from(
                    serde_json::to_vec(&super::super::peer_messages::support()).unwrap(),
                ))
                .unwrap();
            app.oneshot(request).await.unwrap()
        }
    };
    assert_eq!(
        announce(proof.clone(), second_bearer.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let revision = coordinator
        .registry
        .server_roster(&owner, now())
        .unwrap()
        .revision;
    server_membership::refresh(&first).await;
    let current = coordinator.registry.server_roster(&owner, now()).unwrap();
    assert_eq!(current.revision, revision + 1);
    assert_eq!(current.quorum_keys[&first.server_id()], proof.public_key);
    assert!(current.quorum_keys.contains_key(&coordinator.server_id()));
    assert!(
        first
            .registry
            .quorum_registration(&first_bearer)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        announce(proof.clone(), first_bearer.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        announce(alternate, first_bearer).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        coordinator.registry.server_roster(&owner, now()).unwrap(),
        current
    );

    server_membership::refresh(&second).await;
    let offline_roster = second.registry.upstream().unwrap().roster.unwrap();
    let response = request(
        &coordinator_app,
        Method::GET,
        "/api/server-membership/peer-roster",
        json!(null),
        Some(&second_bearer),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(read(response).await.get("quorum_keys").is_none());
    let response = coordinator_app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri("/api/server-membership/peer-roster")
                .header("host", "localhost")
                .header("authorization", format!("Bearer {second_bearer}"))
                .header(QUORUM_KEYS_HEADER, "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut tampered = read(response).await;
    assert!(tampered.get("quorum_agreement_keys").is_none());
    assert_eq!(
        tampered["quorum_keys"][&first.server_id()],
        json!(proof.public_key)
    );
    tampered["quorum_keys"][&first.server_id()] = json!([7; 32].to_vec());
    assert!(
        second
            .registry
            .accept_upstream_snapshot(
                serde_json::from_value(tampered).unwrap(),
                tokio::time::Instant::now(),
            )
            .is_err()
    );
    task.abort();
    drop(first);
    drop(second);
    let (first, _) = open(&first_dir, "workspace");
    let (second, _) = open(&second_dir, "workspace");
    assert_eq!(
        second.registry.upstream().unwrap().roster.unwrap(),
        offline_roster
    );
    assert!(
        second
            .registry
            .quorum_registration(&second_bearer)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        offline_roster.quorum_keys[&first.server_id()],
        proof.public_key
    );

    coordinator
        .registry
        .revoke_server(&owner, &first.server_id(), now())
        .unwrap();
    let updated = coordinator.registry.server_roster(&owner, now()).unwrap();
    assert!(!updated.quorum_keys.contains_key(&first.server_id()));
    assert!(
        !updated
            .quorum_agreement_keys
            .contains_key(&first.server_id())
    );
    assert!(updated.quorum_keys.contains_key(&second.server_id()));
}

#[tokio::test]
async fn workspace_voters_relay_signed_election_messages_after_directory_outage() {
    use crate::{
        access::quorum_relay::PATH,
        access::registry::server_membership::quorum_identity::verify_relay_signature,
        quorum::relay::{
            Delivery, Election, Packet, Poll, RelayRequest, Signed, VoteConfig, WorkspaceGroup,
        },
    };
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    use openraft::{
        raft::{VoteRequest, VoteResponse},
        type_config::alias::VoteOf,
    };

    const WORKSPACE: &str = "live-workspace";
    let (coord_dir, coordinator, coord_app) = node("directory");
    let (anchor_dir, anchor, anchor_app) = node("other-workspace");
    let (sender_dir, sender, _) = node(WORKSPACE);
    let (receiver_dir, receiver, _) = node(WORKSPACE);
    let (coord_url, coord_task) = serve(coord_app).await;
    let serving = Arc::new(std::sync::RwLock::new(anchor_app));
    let (anchor_url, anchor_task) = serve(Router::new().fallback({
        let serving = serving.clone();
        move |request: Request| {
            let app = serving.read().unwrap().clone();
            async move { app.oneshot(request).await.unwrap() }
        }
    }))
    .await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    for (dir, member) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&receiver_dir, &receiver),
    ] {
        join(&coordinator, &owner, &coord_url, dir, member).await;
        server_membership::refresh(member).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    let voters = coordinator
        .registry
        .set_workspace_voters(
            &owner,
            WORKSPACE,
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![sender.server_id(), receiver.server_id()],
            },
            now(),
        )
        .unwrap();
    coordinator
        .registry
        .set_workspace_voters(
            &owner,
            "other-workspace",
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![anchor.server_id()],
            },
            now(),
        )
        .unwrap();
    for member in [&anchor, &sender, &receiver] {
        server_membership::refresh(member).await;
    }
    let group = WorkspaceGroup {
        network_id: coordinator.server_id(),
        workspace_id: WORKSPACE.into(),
        voters_revision: voters.revision,
    };
    let roster = receiver.registry.quorum_routing(&group).unwrap().0;
    let anchor_id = anchor.server_id();
    coord_task.abort();
    let _ = coord_task.await;
    *serving.write().unwrap() = Router::new();
    drop(anchor);
    let (anchor, restarted_app) = open(&anchor_dir, "other-workspace");
    *serving.write().unwrap() = restarted_app;

    // Neither voter has an inbound HTTP listener. Both use the configured anchor.
    let url = format!("{}{PATH}", roster.anchors[&anchor_id]);
    let send = |peer: &Access, request: RelayRequest| {
        let request = peer
            .membership_link
            .client
            .post(&url)
            .header("x-acheflow-request", "1")
            .json(&request);
        async move { request.send().await.unwrap() }
    };
    let proof = |peer: &Access, bytes: Vec<u8>| {
        peer.registry
            .sign_quorum_message(&roster.quorum_keys[&peer.server_id()], &bytes)
            .unwrap()
    };
    let ballot = VoteOf::<VoteConfig>::new(7, sender.server_id());
    let candidate = Packet {
        group: group.clone(),
        id: "10".repeat(16),
        sender_id: sender.server_id(),
        recipient_id: receiver.server_id(),
        expires_at_ms: now() + 15_000,
        election: Election::Vote {
            request: VoteRequest::new(ballot.clone(), None),
        },
    };
    let signed = Signed {
        proof: proof(&sender, candidate.signing_bytes().unwrap()),
        body: candidate.clone(),
    };
    let mut stale = candidate.clone();
    stale.group.voters_revision += 1;
    let stale = Signed {
        proof: proof(&sender, stale.signing_bytes().unwrap()),
        body: stale,
    };
    assert_eq!(
        send(&sender, RelayRequest::Submit(stale)).await.status(),
        StatusCode::CONFLICT
    );
    let mut foreign = candidate.clone();
    foreign.group.workspace_id = "other-workspace".into();
    let foreign = Signed {
        proof: proof(&sender, foreign.signing_bytes().unwrap()),
        body: foreign,
    };
    assert_eq!(
        send(&sender, RelayRequest::Submit(foreign)).await.status(),
        StatusCode::FORBIDDEN
    );
    let forged = Signed {
        proof: proof(&anchor, candidate.signing_bytes().unwrap()),
        body: candidate.clone(),
    };
    assert_eq!(
        send(&anchor, RelayRequest::Submit(forged)).await.status(),
        StatusCode::FORBIDDEN
    );
    for _ in 0..2 {
        assert_eq!(
            send(&sender, RelayRequest::Submit(signed.clone()))
                .await
                .status(),
            StatusCode::ACCEPTED
        );
    }

    let forged_poll = Poll {
        group: group.clone(),
        anchor_id: anchor_id.clone(),
        recipient_id: receiver.server_id(),
        nonce: "24".repeat(16),
        expires_at_ms: now() + 10_000,
        received: vec![candidate.id.clone()],
    };
    let forged = Signed {
        proof: proof(&sender, forged_poll.signing_bytes().unwrap()),
        body: forged_poll,
    };
    assert_eq!(
        send(&sender, RelayRequest::Poll(forged)).await.status(),
        StatusCode::FORBIDDEN
    );

    let receive = async |peer: &Access, nonce: &str, received: Vec<String>| {
        let poll = Poll {
            group: group.clone(),
            anchor_id: anchor_id.clone(),
            recipient_id: peer.server_id(),
            nonce: nonce.repeat(16),
            expires_at_ms: now() + 10_000,
            received,
        };
        let marker = poll.nonce.clone();
        let request = RelayRequest::Poll(Signed {
            proof: proof(peer, poll.signing_bytes().unwrap()),
            body: poll,
        });
        let response = send(peer, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let delivery: Signed<Delivery> = server_membership::read_limited_reply(response, 16 * 1024)
            .await
            .unwrap();
        verify_relay_signature(
            &roster.quorum_keys[&anchor_id],
            &delivery.proof,
            &delivery.body.signing_bytes().unwrap(),
        )
        .unwrap();
        assert_eq!(delivery.body.recipient_id, peer.server_id());
        assert_eq!(delivery.body.group, group);
        assert_eq!(delivery.body.nonce, marker);
        for packet in &delivery.body.packets {
            assert_eq!(packet.body.recipient_id, peer.server_id());
            assert_eq!(packet.body.group, group);
            verify_relay_signature(
                &roster.quorum_keys[&packet.body.sender_id],
                &packet.proof,
                &packet.body.signing_bytes().unwrap(),
            )
            .unwrap();
        }
        delivery.body.packets
    };
    assert!(receive(&sender, "20", vec![]).await.is_empty());
    let delivered = receive(&receiver, "21", vec![]).await;
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].body.id, candidate.id);
    assert!(
        receive(&receiver, "22", vec![candidate.id.clone()])
            .await
            .is_empty()
    );
    assert_eq!(
        send(&sender, RelayRequest::Submit(signed)).await.status(),
        StatusCode::ACCEPTED
    );
    assert!(receive(&receiver, "23", vec![]).await.is_empty());

    let reply = Packet {
        group: group.clone(),
        id: "30".repeat(16),
        sender_id: receiver.server_id(),
        recipient_id: sender.server_id(),
        expires_at_ms: now() + 15_000,
        election: Election::Reply {
            request_id: candidate.id,
            response: VoteResponse::new(ballot, None, true),
        },
    };
    let signed = Signed {
        proof: proof(&receiver, reply.signing_bytes().unwrap()),
        body: reply.clone(),
    };
    assert_eq!(
        send(&receiver, RelayRequest::Submit(signed)).await.status(),
        StatusCode::ACCEPTED
    );
    let response = receive(&sender, "31", vec![]).await;
    assert_eq!(response.len(), 1);
    assert_eq!(response[0].body.id, reply.id);
    assert!(matches!(
        &response[0].body.election,
        Election::Reply { request_id, response }
            if request_id == &"10".repeat(16) && response.vote_granted
    ));
    anchor_task.abort();
}

#[tokio::test]
async fn quorum_client_fails_over_and_fences_poll_results_on_workspace_switch() {
    use crate::{
        access::quorum_relay::PATH,
        quorum::relay::{Client, Election, Packet, VoteConfig, WorkspaceGroup},
    };
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    use axum::middleware::Next;
    use openraft::{raft::VoteRequest, type_config::alias::VoteOf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    const WORKSPACE: &str = "live-workspace";
    let (coord_dir, coordinator, coord_app) = node("directory");
    let first = node("anchor-workspace");
    let second = node("anchor-workspace");
    let ((primary_dir, primary, primary_app), (backup_dir, backup, backup_app)) =
        if first.1.server_id() < second.1.server_id() {
            (first, second)
        } else {
            (second, first)
        };
    let (sender_dir, sender, _) = node(WORKSPACE);
    let (receiver_dir, receiver, _) = node(WORKSPACE);
    let (coord_url, coord_task) = serve(coord_app).await;
    let primary_available = Arc::new(AtomicBool::new(false));
    let primary_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let corrupt = Arc::new(AtomicBool::new(false));
    let primary_app = primary_app.layer(axum::middleware::from_fn({
        let available = primary_available.clone();
        let attempts = primary_attempts.clone();
        let corrupt = corrupt.clone();
        move |request: Request, next: Next| {
            let available = available.load(Ordering::Acquire);
            let corrupt = corrupt.load(Ordering::Acquire);
            attempts.fetch_add(1, Ordering::AcqRel);
            async move {
                if !available {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let response = next.run(request).await;
                if corrupt && response.status() == StatusCode::OK {
                    let mut value = read(response).await;
                    value["body"]["nonce"] = json!("00".repeat(16));
                    Json(value).into_response()
                } else {
                    response
                }
            }
        }
    }));
    let hold_backup = Arc::new(AtomicBool::new(false));
    let backup_available = Arc::new(AtomicBool::new(true));
    let backup_entered = Arc::new(Notify::new());
    let release_backup = Arc::new(Notify::new());
    let backup_app = backup_app.layer(axum::middleware::from_fn({
        let hold = hold_backup.clone();
        let available = backup_available.clone();
        let entered = backup_entered.clone();
        let release = release_backup.clone();
        move |request: Request, next: Next| {
            let hold = hold.load(Ordering::Acquire) && request.uri().path() == PATH;
            let available = available.load(Ordering::Acquire);
            let entered = entered.clone();
            let release = release.clone();
            async move {
                if !available {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let response = next.run(request).await;
                if hold {
                    entered.notify_one();
                    release.notified().await;
                }
                response
            }
        }
    }));
    let (primary_url, primary_task) = serve(primary_app).await;
    let (backup_url, backup_task) = serve(backup_app).await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    for (dir, member) in [
        (&primary_dir, &primary),
        (&backup_dir, &backup),
        (&sender_dir, &sender),
        (&receiver_dir, &receiver),
    ] {
        join(&coordinator, &owner, &coord_url, dir, member).await;
        server_membership::refresh(member).await;
    }
    for (peer, url) in [(&primary, &primary_url), (&backup, &backup_url)] {
        coordinator
            .registry
            .set_server_anchor(&owner, &peer.server_id(), Some(url), now())
            .unwrap();
    }
    let voters = coordinator
        .registry
        .set_workspace_voters(
            &owner,
            WORKSPACE,
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![sender.server_id(), receiver.server_id()],
            },
            now(),
        )
        .unwrap();
    for member in [&primary, &backup, &sender, &receiver] {
        server_membership::refresh(member).await;
    }
    coord_task.abort();
    let _ = coord_task.await;
    let group = WorkspaceGroup {
        network_id: coordinator.server_id(),
        workspace_id: WORKSPACE.into(),
        voters_revision: voters.revision,
    };
    let packet = |tag: &str| Packet {
        group: group.clone(),
        id: tag.repeat(16),
        sender_id: sender.server_id(),
        recipient_id: receiver.server_id(),
        expires_at_ms: now() + 15_000,
        election: Election::Vote {
            request: VoteRequest::new(VoteOf::<VoteConfig>::new(7, sender.server_id()), None),
        },
    };
    let client = Client::new().unwrap();
    let first = packet("64");
    assert_eq!(
        client.submit(sender.as_ref(), first.clone()).await.unwrap(),
        backup.server_id()
    );
    assert_eq!(primary_attempts.load(Ordering::Acquire), 1);
    primary_available.store(true, Ordering::Release);
    assert_eq!(
        client.submit(sender.as_ref(), first.clone()).await.unwrap(),
        primary.server_id()
    );
    let mut received = client.poll(receiver.as_ref(), &group, &[]).await.unwrap();
    assert_eq!(received.len(), 1);
    let received = received.pop().unwrap();
    assert_eq!(received.packet.id, first.id);
    assert_eq!(received.receipts.len(), 2);
    assert!(
        client
            .poll(receiver.as_ref(), &group, &received.receipts)
            .await
            .unwrap()
            .is_empty()
    );

    client.submit(sender.as_ref(), packet("65")).await.unwrap();
    corrupt.store(true, Ordering::Release);
    backup_available.store(false, Ordering::Release);
    let error = client
        .poll(receiver.as_ref(), &group, &[])
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
    corrupt.store(false, Ordering::Release);
    assert_eq!(
        client.poll(receiver.as_ref(), &group, &[]).await.unwrap()[0]
            .packet
            .id,
        "65".repeat(16)
    );

    primary_available.store(false, Ordering::Release);
    backup_available.store(true, Ordering::Release);
    client.submit(sender.as_ref(), packet("66")).await.unwrap();
    hold_backup.store(true, Ordering::Release);
    let change_workspace = async {
        tokio::time::timeout(Duration::from_secs(2), backup_entered.notified())
            .await
            .unwrap();
        receiver
            .host
            .runtime
            .workspace
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = "another-workspace".into();
        release_backup.notify_one();
    };
    let (poll, _) = tokio::join!(
        client.poll(receiver.as_ref(), &group, &[]),
        change_workspace
    );
    assert_eq!(
        poll.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        client
            .poll(receiver.as_ref(), &group, &[])
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    primary_task.abort();
    backup_task.abort();
}

#[tokio::test]
async fn openraft_processes_relayed_pre_vote_and_durably_grants_vote() {
    use crate::quorum::{
        GroupIdentity, LogStore, ReplicatedState,
        relay::{ElectionRelay, VoteConfig, WorkspaceGroup},
    };
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    use openraft::entry::RaftEntry;
    use openraft::errors::{RPCError, ReplicationClosed, StreamingError, Unreachable};
    use openraft::network::{NetVote, RPCOption};
    use openraft::raft::{
        AppendEntriesRequest, AppendResult, SnapshotResponse, VoteRequest, VoteResponse,
    };
    use openraft::storage::{RaftLogStorage, RaftLogStorageExt};
    use openraft::testing::membership_ent;
    use openraft::type_config::alias::{EntryOf, SnapshotOf, VoteOf};
    use openraft::{Config, Raft, RaftLogReader, RaftNetworkFactory, RaftNetworkV2};
    use std::io::Cursor;
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    struct NoApplicationState;
    impl ReplicatedState<VoteConfig> for NoApplicationState {
        fn apply(&mut self, _: &EntryOf<VoteConfig>) {}
    }

    struct NoReplication;
    impl RaftNetworkFactory<VoteConfig> for NoReplication {
        type Network = Self;
        async fn new_client(&mut self, _: String, _: &openraft::BasicNode) -> Self {
            Self
        }
    }
    impl RaftNetworkV2<VoteConfig> for NoReplication {
        type SnapshotData = Cursor<Vec<u8>>;
        async fn append_entries(
            &mut self,
            _: AppendEntriesRequest<VoteConfig>,
            _: RPCOption,
        ) -> Result<AppendResult<VoteConfig>, RPCError<VoteConfig>> {
            Err(Unreachable::from_string("Vote-only fixture").into())
        }
        async fn vote(
            &mut self,
            _: VoteRequest<VoteConfig>,
            _: RPCOption,
        ) -> Result<VoteResponse<VoteConfig>, RPCError<VoteConfig>> {
            Err(Unreachable::from_string("Vote-only fixture").into())
        }
        async fn full_snapshot(
            &mut self,
            _: VoteOf<VoteConfig>,
            _: SnapshotOf<VoteConfig, Self::SnapshotData>,
            _: impl Future<Output = ReplicationClosed> + Send + 'static,
            _: RPCOption,
        ) -> Result<SnapshotResponse<VoteConfig>, StreamingError<VoteConfig>> {
            Err(Unreachable::from_string("Vote-only fixture").into())
        }
    }

    const WORKSPACE: &str = "live-workspace";
    let (coord_dir, coordinator, coord_app) = node("directory");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, _) = node(WORKSPACE);
    let (receiver_dir, receiver, _) = node(WORKSPACE);
    let (coord_url, coord_task) = serve(coord_app).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    for (dir, member) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&receiver_dir, &receiver),
    ] {
        join(&coordinator, &owner, &coord_url, dir, member).await;
        server_membership::refresh(member).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    let member_ids = vec![sender.server_id(), receiver.server_id()];
    let voters = coordinator
        .registry
        .set_workspace_voters(
            &owner,
            WORKSPACE,
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: member_ids.clone(),
            },
            now(),
        )
        .unwrap();
    for member in [&anchor, &sender, &receiver] {
        server_membership::refresh(member).await;
    }
    coord_task.abort();
    let _ = coord_task.await;
    let group = WorkspaceGroup {
        network_id: coordinator.server_id(),
        workspace_id: WORKSPACE.into(),
        voters_revision: voters.revision,
    };
    let directory = tempfile::tempdir().unwrap();
    let start = async |server: String, configured: Vec<String>, workspace: &str| {
        let identity = GroupIdentity {
            network_id: group.network_id.clone(),
            workspace_id: Some(workspace.into()),
            server_id: server.clone(),
        };
        let path = directory
            .path()
            .join(format!("{server}-{workspace}-{}.redb", configured.len()));
        let mut store = LogStore::<VoteConfig>::create(&path, &identity).unwrap();
        let initial = membership_ent::<VoteConfig>(
            0,
            sender.server_id(),
            0,
            vec![configured.into_iter().collect()],
        );
        let log_id = initial.log_id();
        store.blocking_append([initial]).await.unwrap();
        store.save_committed(Some(log_id.clone())).await.unwrap();
        let machine = store.state_machine(NoApplicationState).await.unwrap();
        let config = Arc::new(Config {
            enable_elect: false,
            ..Config::default()
        });
        let raft = Raft::new(server, config, NoReplication, store, machine)
            .await
            .unwrap();
        (raft, identity, path, log_id)
    };
    let serving_sender = ElectionRelay::new(sender.clone(), group.clone()).unwrap();
    let serving_receiver = ElectionRelay::new(receiver.clone(), group.clone()).unwrap();
    let stop = CancellationToken::new();
    let (wrong_raft, _, _, _) =
        start(receiver.server_id(), member_ids.clone(), "other-workspace").await;
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            serving_receiver.run(&wrong_raft, &stop)
        )
        .await
        .unwrap()
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::InvalidInput
    );
    wrong_raft.shutdown().await.unwrap();
    let (wrong_voters, _, _, _) =
        start(receiver.server_id(), vec![receiver.server_id()], WORKSPACE).await;
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            serving_receiver.run(&wrong_voters, &stop)
        )
        .await
        .unwrap()
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    wrong_voters.shutdown().await.unwrap();
    let (raft_sender, _, _, _) = start(sender.server_id(), member_ids.clone(), WORKSPACE).await;
    let (raft_receiver, identity, path, log_id) =
        start(receiver.server_id(), member_ids, WORKSPACE).await;
    let before = raft_receiver
        .with_raft_state(|state| state.vote_ref().clone())
        .await
        .unwrap();
    let exchange = async {
        let mut network = serving_sender.link(receiver.server_id());
        let ballot = VoteOf::<VoteConfig>::new(7, sender.server_id());
        let deadline = RPCOption::new(Duration::from_secs(3));
        let nomination = VoteRequest::<VoteConfig>::new(ballot.clone(), Some(log_id.clone()));
        let preview = NetVote::pre_vote(&mut network, nomination.clone(), deadline.clone())
            .await
            .unwrap();
        assert!(preview.vote_granted);
        assert_eq!(
            raft_receiver
                .with_raft_state(|state| state.vote_ref().clone())
                .await
                .unwrap(),
            before
        );
        let actual = NetVote::vote(&mut network, nomination, deadline.clone())
            .await
            .unwrap();
        assert!(actual.vote_granted);
        assert_eq!(actual.vote, ballot);
        let old_vote = VoteRequest::<VoteConfig>::new(
            VoteOf::<VoteConfig>::new(6, sender.server_id()),
            Some(log_id),
        );
        assert!(
            !NetVote::vote(&mut network, old_vote, deadline)
                .await
                .unwrap()
                .vote_granted
        );
        stop.cancel();
        ballot
    };
    let (ballot, left, right) = tokio::join!(
        exchange,
        serving_sender.run(&raft_sender, &stop),
        serving_receiver.run(&raft_receiver, &stop)
    );
    left.unwrap();
    right.unwrap();
    let mut offline = serving_sender.link(receiver.server_id());
    let nomination = VoteRequest::<VoteConfig>::new(ballot.clone(), None);
    assert!(
        NetVote::pre_vote(
            &mut offline,
            nomination,
            RPCOption::new(Duration::from_millis(240))
        )
        .await
        .is_err()
    );
    raft_sender.shutdown().await.unwrap();
    raft_receiver.shutdown().await.unwrap();
    drop(raft_receiver);
    let mut store = LogStore::<VoteConfig>::open(&path, &identity).unwrap();
    assert_eq!(store.read_vote().await.unwrap(), Some(ballot));
    anchor_task.abort();
}

#[tokio::test]
async fn replication_frames_require_the_pinned_recipient_and_workspace_after_restart() {
    use crate::quorum::{
        relay::{Client, MESSAGE_TTL_MS, Poll, Signed, WorkspaceGroup},
        replication::{
            Header, MAX_REPLICATION_BYTES, ReplicationKind, ReplicationPeer, ReplicationPoll,
            ReplicationRequest, SealedFrame,
        },
    };
    use acheflow_media_api::server_membership::SetWorkspaceVoters;

    const WORKSPACE: &str = "live-workspace";
    let (coord_dir, coordinator, coord_app) = node("directory");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, _) = node(WORKSPACE);
    let (receiver_dir, receiver, _) = node(WORKSPACE);
    let (other_dir, other, _) = node(WORKSPACE);
    let (coordinator_url, task) = serve(coord_app).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    for (dir, member) in [
        (&anchor_dir, &anchor),
        (&sender_dir, &sender),
        (&receiver_dir, &receiver),
        (&other_dir, &other),
    ] {
        join(&coordinator, &owner, &coordinator_url, dir, member).await;
        server_membership::refresh(member).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    let voters = coordinator
        .registry
        .set_workspace_voters(
            &owner,
            WORKSPACE,
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![sender.server_id(), receiver.server_id(), other.server_id()],
            },
            now(),
        )
        .unwrap();
    for member in [&anchor, &sender, &receiver, &other] {
        server_membership::refresh(member).await;
    }
    let group = WorkspaceGroup {
        network_id: coordinator.server_id(),
        workspace_id: WORKSPACE.into(),
        voters_revision: voters.revision,
    };
    let current = sender.registry.upstream().unwrap().roster.unwrap();
    assert_eq!(current.quorum_agreement_keys.len(), 5);
    let receiver_key = current.quorum_agreement_keys[&receiver.server_id()];
    let receiver_id = receiver.server_id();
    task.abort();
    let _ = task.await;
    drop(receiver);
    let (receiver, _) = open(&receiver_dir, WORKSPACE);
    assert_eq!(
        receiver
            .registry
            .upstream()
            .unwrap()
            .roster
            .unwrap()
            .quorum_agreement_keys[&receiver_id],
        receiver_key
    );

    let header = Header {
        group: group.clone(),
        id: "41".repeat(16),
        sender_id: sender.server_id(),
        recipient_id: receiver_id,
        kind: ReplicationKind::AppendEntries,
        expires_at_ms: now() + MESSAGE_TTL_MS,
    };
    let payload = b"private fixture log payload";
    let first = sender.seal_frame(header.clone(), payload).unwrap();
    let second = sender.seal_frame(header.clone(), payload).unwrap();
    assert_ne!(first.nonce, second.nonce);
    let wire = serde_json::to_vec(&first).unwrap();
    assert!(
        !first
            .ciphertext
            .windows(payload.len())
            .any(|window| window == payload)
    );
    let frame: SealedFrame = serde_json::from_slice(&wire).unwrap();
    assert_eq!(receiver.open_frame(&group, &frame).unwrap(), payload);
    assert!(other.open_frame(&group, &frame).is_err());

    let mut tampered = frame.clone();
    tampered.header.kind = ReplicationKind::SnapshotChunk;
    assert!(receiver.open_frame(&group, &tampered).is_err());
    tampered = frame.clone();
    tampered.ciphertext[0] ^= 1;
    assert!(receiver.open_frame(&group, &tampered).is_err());
    tampered = frame.clone();
    tampered.header.recipient_id = other.server_id();
    assert!(other.open_frame(&group, &tampered).is_err());
    let mut foreign_group = group.clone();
    foreign_group.workspace_id = "foreign-workspace".into();
    assert!(receiver.open_frame(&foreign_group, &frame).is_err());

    let mut snapshot = header;
    snapshot.id = "42".repeat(16);
    snapshot.kind = ReplicationKind::SnapshotChunk;
    let data = vec![0x5d; MAX_REPLICATION_BYTES];
    let chunk = sender.seal_frame(snapshot.clone(), &data).unwrap();
    assert_eq!(receiver.open_frame(&group, &chunk).unwrap(), data);
    assert!(
        sender
            .seal_frame(snapshot, &vec![0; MAX_REPLICATION_BYTES + 1])
            .is_err()
    );
    let client = Client::new().unwrap();
    let path = crate::access::quorum_relay::REPLICATION_PATH;
    let post = |body: ReplicationRequest| {
        let request = sender
            .membership_link
            .client
            .post(format!("{anchor_url}{path}"))
            .header("x-acheflow-request", "1")
            .json(&body);
        async move { request.send().await.unwrap() }
    };
    let mut invalid_frame = frame.clone();
    invalid_frame.ciphertext[0] ^= 1;
    assert_eq!(
        post(ReplicationRequest::Submit(invalid_frame))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let poll = Poll {
        group: group.clone(),
        anchor_id: anchor.server_id(),
        recipient_id: receiver.server_id(),
        nonce: "43".repeat(16),
        expires_at_ms: now() + MESSAGE_TTL_MS,
        received: Vec::new(),
    };
    let proof = receiver
        .registry
        .sign_quorum_message(
            &current.quorum_keys[&receiver.server_id()],
            &poll.signing_bytes().unwrap(),
        )
        .unwrap();
    let replayed = ReplicationRequest::Poll(Signed {
        body: ReplicationPoll(poll),
        proof,
    });
    assert_eq!(post(replayed).await.status(), StatusCode::FORBIDDEN);

    for outbound in [&frame, &frame, &chunk] {
        assert_eq!(
            client
                .submit_replication(sender.as_ref(), outbound)
                .await
                .unwrap(),
            anchor.server_id()
        );
    }
    assert!(
        client
            .poll_replication(other.as_ref(), &group, &[])
            .await
            .unwrap()
            .is_empty()
    );
    let pending = client
        .poll_replication(receiver.as_ref(), &group, &[])
        .await
        .unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].header.id, frame.header.id);
    assert_eq!(pending[0].data, payload);
    assert_eq!(pending[1].header.id, chunk.header.id);
    assert_eq!(pending[1].data, data);
    let receipts: Vec<_> = pending
        .into_iter()
        .flat_map(|frame| frame.receipts)
        .collect();
    assert!(
        client
            .poll_replication(receiver.as_ref(), &group, &receipts)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        client
            .submit_replication(sender.as_ref(), &frame)
            .await
            .unwrap(),
        anchor.server_id()
    );
    assert!(
        client
            .poll_replication(receiver.as_ref(), &group, &[])
            .await
            .unwrap()
            .is_empty()
    );

    // Acknowledged frames must free the sender's active quota while their
    // IDs still suppress retries.
    let mut previous = Vec::new();
    for id in 0..18_u8 {
        let mut next = frame.header.clone();
        next.id = format!("{:032x}", u128::from(id));
        let next = sender.seal_frame(next, payload).unwrap();
        client
            .submit_replication(sender.as_ref(), &next)
            .await
            .unwrap();
        let mut packets = client
            .poll_replication(receiver.as_ref(), &group, &previous)
            .await
            .unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].header.id, next.header.id);
        previous = packets.pop().unwrap().receipts;
    }
    receiver
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .id = "foreign-workspace".into();
    assert!(receiver.open_frame(&group, &chunk).is_err());
    assert!(
        client
            .poll_replication(receiver.as_ref(), &group, &[])
            .await
            .is_err()
    );
    anchor_task.abort();
}
