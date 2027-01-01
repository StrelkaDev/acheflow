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
    open_catalog(&dir.path(), workspace)
}

fn test_project() -> acheflow_media_api::server_workspace::ProjectId {
    "a".repeat(64).try_into().unwrap()
}

fn open_catalog(path: &std::path::Path, workspace: &str) -> (Arc<Access>, Router) {
    let (host, _) = crate::control::tests::host();
    *host.runtime.workspace.write().unwrap() = Some(acheflow_media_api::workspace::Workspace {
        id: workspace.into(),
        project_id: test_project(),
        ..Default::default()
    });
    let access = Access::open(path.to_path_buf(), host).unwrap();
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
        .header(
            server_membership::VERSION_HEADER,
            server_membership::VERSION,
        )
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
    exchange_authenticated_probes(node).await;
}

#[tokio::test]
async fn infrastructure_only_coordinator_and_anchor_relay_between_studios() {
    exchange_authenticated_probes(|_| {
        let dir = Directory::new();
        let host = crate::control::ControlHost::infrastructure();
        let access = Access::open(dir.path(), host).unwrap();
        assert!(access.host.runtime.workspace.read().unwrap().is_none());
        assert!(access.host.installed_ids().is_empty());
        assert!(
            access
                .host
                .provider_catalog
                .read()
                .unwrap()
                .installed
                .is_empty()
        );
        let app = access.protect(access.routes());
        (dir, access, app)
    })
    .await;
}

async fn exchange_authenticated_probes(network_node: fn(&str) -> (Directory, Arc<Access>, Router)) {
    let (coordinator_dir, coordinator, coordinator_app) = network_node("coord-workspace");
    let (anchor_dir, anchor, anchor_app) = network_node("anchor-workspace");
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
        project_events::{EventInput, EventPage, ProjectEvent, RunTransition},
        relay::RelayInput,
        workspace::Orientation,
    };

    const WORKSPACE: &str = "stream-workspace";
    const CURRENT: &str = "/api/project-events?workspace_id=stream-workspace&project_id=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const ARCHIVE: &str = "/api/project-events/coordinator-history?workspace_id=stream-workspace&project_id=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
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
    let project_id = sender.host.runtime.saved_state().1.unwrap().project_id;
    let recipient_token = recipient_dir.owner();
    let interaction = |id: &str| {
        json!({
            "type":"interaction", "event_id":id, "interaction_id":"lights", "outcome":"completed"
        })
    };
    let event = |event: Value| {
        serde_json::from_value::<EventInput>(json!({
            "project_id":project_id,"source":"fixture-provider", "occurred_at_ms":1, "event":event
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
    let staged = sender
        .registry
        .staged_project_events(WORKSPACE, &project_id, &network)
        .unwrap();
    assert_eq!(staged.len(), inputs.len());
    drop(sender);
    let (sender, _) = open(&sender_dir, "another-workspace");
    super::super::project_events::flush(&sender).await;
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
            .unwrap()
            .is_empty()
    );
    let restored = sender
        .registry
        .staged_project_events(WORKSPACE, &project_id, &network)
        .unwrap();
    assert!(
        staged
            .iter()
            .zip(&restored)
            .all(|(before, after)| before.ticket == after.ticket)
    );
    assert_eq!(restored.len(), staged.len());
    switch(&sender, WORKSPACE);
    server_membership::refresh(&sender).await;
    for peer in [&recipient, &sender, &anchor, &recipient] {
        refresh(peer).await;
    }
    super::super::project_events::flush(&sender).await;
    assert!(
        sender
            .registry
            .staged_project_events(WORKSPACE, &project_id, &network)
            .unwrap()
            .is_empty()
    );
    let pending = sender
        .registry
        .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
        assert!(
            first
                .records
                .iter()
                .any(|record| &record.input == interaction)
        );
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
            .unwrap()
            .is_empty()
    );
    let retried = read_page(recipient_app.clone(), CURRENT).await;
    assert_eq!(first.records, retried.records);

    let receipt = event(json!({
        "type":"client_execution", "event_id":"client-receipt", "action":"chat.send", "outcome":"unknown"
    }));
    let live_start = EventInput {
        project_id: Some(project_id.clone()),
        source: "live".into(),
        occurred_at_ms: 2,
        event: ProjectEvent::LiveFormat {
            run_id: "format-run".into(),
            orientation: Orientation::Vertical,
            transition: RunTransition::Started,
        },
    };
    let relay_start = EventInput {
        project_id: Some(project_id.clone()),
        source: "relay".into(),
        occurred_at_ms: 3,
        event: ProjectEvent::RelayRoute {
            run_id: "relay-run".into(),
            input: RelayInput::Rtmp,
            port: 1935,
            transition: RunTransition::Started,
        },
    };
    let correction = event(
        json!({"type":"donation_correction", "source_revision":1, "donation":{
            "id":"donation", "extension_id":"fixture-provider", "channel_id":"channel",
            "display_name":"Viewer", "amount_minor":110, "currency":"EUR", "message":"Corrected",
            "occurred_at_ms":1
        }}),
    );
    for input in [&receipt, &live_start, &relay_start, &correction] {
        sender.queue_project_event(WORKSPACE, input.clone());
    }
    super::super::project_events::flush(&sender).await;
    journal::flush(&sender).await;
    poll_inbox(&recipient).await;
    let page = read_page(recipient_app, CURRENT).await;
    assert_eq!(page.records.len(), first.records.len() + 4);
    for input in [&receipt, &live_start, &relay_start, &correction] {
        assert!(
            page.records
                .iter()
                .any(|record| &record.input == input && record.server_id == origin)
        );
    }
    poll_inbox(&sender).await;

    sender.queue_project_event(WORKSPACE, event(interaction("after-observations")));
    super::super::project_events::flush(&sender).await;
    assert_eq!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
            .unwrap()
            .is_empty()
    );
    drop(sender);
    let (sender, _) = open(&sender_dir, WORKSPACE);
    assert!(
        sender
            .registry
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
    use server_membership::{DIRECTORY_VOTERS_PATH, HANDOFF_PATH};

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
    // Catalog voters are independent of active workspace membership.
    *late.host.runtime.workspace.write().unwrap() = None;
    server_membership::refresh(&late).await;
    let response = request(
        &old_app,
        Method::PUT,
        DIRECTORY_VOTERS_PATH,
        json!({"expected_revision":0,"server_ids":[network,successor,late.server_id()]}),
        Some(&old_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let voters: acheflow_media_api::server_membership::DirectoryVoters =
        serde_json::from_value(read(response).await).unwrap();
    assert_eq!(voters.revision, 1);
    assert!(voters.server_ids.contains(&late.server_id()));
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
    assert_eq!(activated.directory_voters.as_ref(), Some(&voters));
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
            .pending_deliveries(WORKSPACE, &network, Some(&test_project()))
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
    assert_eq!(roster.directory_voters.as_ref(), Some(&voters));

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
                .header(
                    server_membership::VERSION_HEADER,
                    server_membership::VERSION,
                )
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
                .header(
                    server_membership::VERSION_HEADER,
                    server_membership::VERSION,
                )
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
            Delivery, Election, Packet, Poll, QuorumGroup, RelayRequest, Signed, VoteConfig,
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
    let group = QuorumGroup {
        network_id: coordinator.server_id(),
        workspace_id: Some(WORKSPACE.into()),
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
    foreign.group.workspace_id = Some("other-workspace".into());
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
        quorum::relay::{Client, Election, Packet, QuorumGroup, VoteConfig},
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
    let group = QuorumGroup {
        network_id: coordinator.server_id(),
        workspace_id: Some(WORKSPACE.into()),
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
async fn openraft_processes_relayed_votes_log_and_snapshot() {
    check_relayed_raft_replication(Some("live-workspace")).await;
}

#[tokio::test]
async fn directory_openraft_processes_relayed_votes_log_and_snapshot_without_workspace() {
    check_relayed_raft_replication(None).await;
}

#[tokio::test]
async fn directory_openraft_elects_a_replacement_and_requires_a_majority() {
    check_directory_elections(false).await;
}

#[tokio::test]
async fn directory_openraft_only_commits_on_the_majority_side_of_a_live_partition() {
    check_directory_elections(true).await;
}

#[tokio::test]
async fn directory_anchor_publishes_majority_recovery_certificate_with_coordinator_offline() {
    use super::super::{
        directory_quorum, registry::server_membership::directory_recovery::RecoveryPublication,
    };
    use acheflow_media_api::server_membership::{
        PeerSnapshot, ServerConnection, ServerConnectionState, SetDirectoryVoters,
        SetWorkspaceVoters,
    };
    use openraft::async_runtime::watch::WatchReceiver;
    use tokio_util::sync::CancellationToken;

    // Shutdown stops new work, but an in-flight Raft RPC may still own the
    // relay and its Access. Drop the last owner here before reopening the file.
    async fn close_store(mut access: Arc<Access>, node: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match Arc::try_unwrap(access) {
                    Ok(store) => return drop(store),
                    Err(shared) => access = shared,
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{node} still owns the access store after shutdown"));
    }

    let (coord_dir, coordinator, coord_app) = node("coordinator");
    let (anchor_dir, anchor, anchor_app) = node("anchor");
    let (witness_dir, witness, witness_app) = node("witness");
    let (standby_dir, standby, standby_app) = node("recovery-workspace");
    let (joined_dir, joined, joined_app) = node("new member");
    let (standby_url, standby_task) = serve(standby_app).await;
    let network_app = coord_app.clone().layer(axum::middleware::from_fn(
        |request: Request, next: axum::middleware::Next| async move {
            let mut response = next.run(request).await;
            response.headers_mut().insert(
                axum::http::header::CONNECTION,
                axum::http::HeaderValue::from_static("close"),
            );
            response
        },
    ));
    // Wait for accepted HTTP connections to close before reopening either
    // node's access store. Aborting axum's listener leaves those tasks alive.
    let serve_until = async |app: Router, stop: CancellationToken| {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        (url, task)
    };
    let coord_http = CancellationToken::new();
    let witness_http = CancellationToken::new();
    let (coord_url, coord_task) = serve_until(network_app, coord_http.clone()).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let (witness_url, witness_task) = serve_until(witness_app, witness_http.clone()).await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    join(&coordinator, &owner, &coord_url, &anchor_dir, &anchor).await;
    join(&coordinator, &owner, &coord_url, &witness_dir, &witness).await;
    join(&coordinator, &owner, &coord_url, &standby_dir, &standby).await;
    for member in [&anchor, &witness, &standby] {
        server_membership::refresh(member).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    coordinator
        .registry
        .set_server_anchor(&owner, &witness.server_id(), Some(&witness_url), now())
        .unwrap();
    coordinator
        .registry
        .set_server_anchor(&owner, &standby.server_id(), Some(&standby_url), now())
        .unwrap();
    let bootstrap = coordinator
        .registry
        .set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision: 0,
                server_ids: vec![anchor.server_id(), witness.server_id(), standby.server_id()],
            },
            now(),
        )
        .unwrap();
    // Activating publishes the bootstrap group even though the issuer is not a voter.
    assert!(
        coordinator
            .registry
            .prepare_directory_quorum()
            .unwrap()
            .is_none()
    );
    let token = anchor.registry.upstream().unwrap().token;
    let receive_public = |version| {
        let (roster, workspace_voters, authority) =
            coordinator.registry.peer_roster(&token, version).unwrap();
        anchor.registry.accept_upstream_snapshot(
            PeerSnapshot {
                roster,
                saved_project: None,
                executor_rules: None,
                message_support: Vec::new(),
                workspace_voters,
                directory_authority: Some(authority),
            },
            tokio::time::Instant::now(),
        )
    };
    receive_public(8).unwrap();
    let group = anchor.registry.prepare_directory_quorum().unwrap().unwrap();
    let checkpoint = anchor
        .registry
        .directory_checkpoint(&group)
        .unwrap()
        .unwrap();
    assert!(
        anchor
            .registry
            .prepare_directory_recovery(&checkpoint, 1, &[])
            .unwrap()
            .is_none()
    );

    server_membership::refresh(&anchor).await;
    assert!(
        anchor
            .registry
            .prepare_directory_recovery(&checkpoint, 1, &[])
            .unwrap()
            .is_some()
    );
    let workspace = "recovery-workspace";
    coordinator
        .registry
        .set_workspace_voters(
            &owner,
            workspace,
            Some(workspace),
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![coordinator.server_id(), standby.server_id()],
            },
            now(),
        )
        .unwrap();
    receive_public(8).unwrap();
    let checkpoint = anchor
        .registry
        .directory_checkpoint(&group)
        .unwrap()
        .unwrap();
    assert!(
        anchor
            .registry
            .prepare_directory_recovery(&checkpoint, 1, &[])
            .unwrap()
            .is_none()
    );

    server_membership::refresh(&anchor).await;
    server_membership::refresh(&witness).await;
    server_membership::refresh(&standby).await;
    let witness_token = witness.registry.upstream().unwrap().token;
    coord_http.cancel();
    coord_task.await.unwrap();
    let (raft, relay) = directory_quorum::open(anchor.clone(), group.clone())
        .await
        .unwrap();
    let (follower, follower_relay) = directory_quorum::open(witness.clone(), group.clone())
        .await
        .unwrap();
    follower.runtime_config().elect(false);
    let start_follower = tokio::sync::Notify::new();
    let stop = CancellationToken::new();
    let stop_witness = CancellationToken::new();
    let witness_down = tokio::sync::Notify::new();
    let role_path = format!("/api/server-membership/members/{}", witness.server_id());
    let verify =
        async {
            raft.trigger().elect(true).await.unwrap();
            assert!(
                raft.wait(Some(Duration::from_secs(2)))
                    .current_leader(anchor.server_id(), "anchor alone cannot elect a leader")
                    .await
                    .is_err()
            );
            assert!(anchor.directory_recovery.publication().is_none());
            start_follower.notify_one();
            let endpoint = format!(
                "{anchor_url}{}",
                server_membership::DIRECTORY_RECOVERY_CERTIFICATE_PATH
            );
            let publication = tokio::time::timeout(Duration::from_secs(18), async {
                loop {
                    let response = witness
                        .membership_link
                        .client
                        .get(&endpoint)
                        .bearer_auth(&witness_token)
                        .send()
                        .await
                        .unwrap();
                    if response.status().is_success() {
                        break response.json::<RecoveryPublication>().await.unwrap();
                    }
                    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("remaining majority publishes the anchor's recovery certificate");
            assert_eq!(publication.checkpoint, checkpoint);
            assert_eq!(publication.readiness.candidate, anchor.server_id());
            assert_eq!(
                publication.readiness.term,
                raft.metrics().borrow_watched().current_term
            );
            assert!(
                publication
                    .certificate
                    .verifies(&checkpoint, &publication.readiness)
            );
            let receipts: BTreeSet<_> = publication
                .certificate
                .receipts
                .iter()
                .map(|receipt| receipt.voter.clone())
                .collect();
            assert_eq!(
                receipts,
                BTreeSet::from([anchor.server_id(), witness.server_id()])
            );
            let mut bad = publication.certificate.clone();
            bad.receipts[1] = bad.receipts[0].clone();
            assert!(!bad.verifies(&checkpoint, &publication.readiness));
            let mut bad = publication.certificate.clone();
            bad.index += 1;
            assert!(!bad.verifies(&checkpoint, &publication.readiness));
            let unauthorized = witness
                .membership_link
                .client
                .get(&endpoint)
                .send()
                .await
                .unwrap();
            assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
            let unauthorized = witness
                .membership_link
                .client
                .get(&endpoint)
                .bearer_auth(coord_dir.owner())
                .send()
                .await
                .unwrap();
            assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
            // A certificate published before the write fence cannot substitute
            // for the offline coordinator's directory.
            server_membership::refresh(&witness).await;
            assert_eq!(
                witness.registry.upstream().unwrap().roster,
                Some(checkpoint.roster.clone())
            );
            let seal = server_membership::DIRECTORY_WRITE_SEAL_PATH;
            let owner_token = coord_dir.owner();
            assert_eq!(
                request(&coord_app, Method::PUT, seal, json!(publication), None)
                    .await
                    .status(),
                StatusCode::UNAUTHORIZED,
            );
            let mut invalid = publication.clone();
            invalid.certificate = bad;
            assert_eq!(
                request(
                    &coord_app,
                    Method::PUT,
                    seal,
                    json!(invalid),
                    Some(&owner_token)
                )
                .await
                .status(),
                StatusCode::CONFLICT,
            );
            assert!(
                !coordinator
                    .registry
                    .server_roster(&owner, now())
                    .unwrap()
                    .directory_writes_sealed
            );
            for _ in 0..2 {
                assert_eq!(
                    request(
                        &coord_app,
                        Method::PUT,
                        seal,
                        json!(publication),
                        Some(&owner_token)
                    )
                    .await
                    .status(),
                    StatusCode::NO_CONTENT,
                );
            }
            let sealed = coordinator.registry.server_roster(&owner, now()).unwrap();
            assert!(sealed.directory_writes_sealed);
            assert_eq!(sealed.revision, publication.checkpoint.roster.revision + 1);
            assert_eq!(
                coordinator
                    .registry
                    .set_workspace_voters(
                        &owner,
                        workspace,
                        Some(workspace),
                        SetWorkspaceVoters {
                            expected_revision: 1,
                            server_ids: vec![coordinator.server_id()]
                        },
                        now(),
                    )
                    .unwrap_err()
                    .status(),
                409,
            );

            // A peer can upgrade from the legacy projection at the new revision.
            receive_public(7).unwrap();
            receive_public(8).unwrap();
            assert!(receive_public(7).is_err());
            let private = coordinator
                .registry
                .export_directory_replica(&token)
                .unwrap();
            anchor
                .registry
                .accept_directory_replica(&token, private)
                .unwrap();
            let next = tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let response = witness
                        .membership_link
                        .client
                        .get(&endpoint)
                        .bearer_auth(&witness_token)
                        .send()
                        .await
                        .unwrap();
                    if response.status().is_success() {
                        let candidate = response.json::<RecoveryPublication>().await.unwrap();
                        if candidate.checkpoint.roster.directory_writes_sealed {
                            break candidate;
                        }
                    } else {
                        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("majority publishes a certificate for the sealed directory");
            assert_eq!(next.checkpoint.roster, sealed);
            assert!(next.certificate.verifies(&next.checkpoint, &next.readiness));
            let mut tampered = next.clone();
            tampered.certificate.index += 1;
            assert!(
                witness
                    .registry
                    .accept_recovered_directory(
                        &witness_token,
                        &anchor.server_id(),
                        &anchor_url,
                        tampered,
                    )
                    .is_err()
            );
            assert!(
                witness
                    .registry
                    .accept_recovered_directory(
                        &witness_token,
                        &standby.server_id(),
                        &anchor_url,
                        next.clone(),
                    )
                    .is_err()
            );

            server_membership::refresh(&witness).await;
            let recovered = witness.registry.upstream().unwrap();
            assert_eq!(recovered.roster.as_ref(), Some(&sealed));
            assert_eq!(recovered.endpoint, coord_url);
            assert!(
                !witness
                    .registry
                    .accept_recovered_directory(
                        &witness_token,
                        &anchor.server_id(),
                        &anchor_url,
                        next.clone(),
                    )
                    .unwrap()
            );
            assert!(
                witness
                    .registry
                    .accept_recovered_directory(
                        &witness_token,
                        &anchor.server_id(),
                        &anchor_url,
                        publication,
                    )
                    .is_err()
            );
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.set_reuseaddr(true).unwrap();
            socket
                .bind(coord_url.strip_prefix("http://").unwrap().parse().unwrap())
                .unwrap();
            let listener = socket.listen(16).unwrap();
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let probe = calls.clone();
            let old_endpoint = tokio::spawn(async move {
                let router = Router::new().fallback(move || {
                    let probe = probe.clone();
                    async move {
                        probe.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                });
                axum::serve(listener, router).await.unwrap();
            });
            server_membership::refresh(&witness).await;
            assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
            let witness_app = witness.protect(witness.routes());
            let response = request(
                &witness_app,
                Method::GET,
                "/api/server-membership/connection",
                json!(null),
                Some(&witness_dir.owner()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let status: ServerConnection = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 768 * 1024)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(status.state, ServerConnectionState::Unreachable);
            let active = status.directory_recovery.unwrap();
            assert_eq!(active.anchor_id, anchor.server_id());
            assert_eq!(active.endpoint, anchor_url);
            assert_eq!(active.roster_revision, sealed.revision);
            old_endpoint.abort();
            let _ = old_endpoint.await;
            let anchor_app = anchor.protect(anchor.routes());
            let anchor_token = anchor_dir.owner();
            let mut voters = vec![anchor.server_id(), witness.server_id()];
            voters.sort();
            let change_path = server_membership::DIRECTORY_CHANGE_PATH;
            let voter_request = json!({
                "expected_revision": bootstrap.revision,
                "server_ids": voters,
            });
            let response = request(
                &anchor_app,
                Method::PUT,
                change_path,
                voter_request.clone(),
                Some(&anchor_token),
            )
            .await;
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(
                status,
                StatusCode::ACCEPTED,
                "{}",
                String::from_utf8_lossy(&body)
            );

            tokio::time::timeout(Duration::from_secs(22), async {
                loop {
                    for member in [&witness, &standby] {
                        server_membership::refresh(member).await;
                    }
                    let committed = [&raft, &follower].iter().all(|node| {
                        node.metrics()
                            .borrow_watched()
                            .committed_membership_config
                            .voter_ids()
                            .eq(voters.iter().cloned())
                    });
                    let published = [
                        (&anchor, &anchor_dir),
                        (&witness, &witness_dir),
                        (&standby, &standby_dir),
                    ]
                    .iter()
                    .all(|(node, dir)| {
                        let owner = node.registry.authenticate(&dir.owner(), now()).unwrap();
                        let roster = node.registry.server_roster(&owner, now()).unwrap();
                        roster.directory_voter_change.is_none()
                            && roster.directory_voter_history.last().is_some_and(|update| {
                                update.voters.revision == bootstrap.revision + 1
                                    && update.voters.server_ids == voters
                            })
                    });
                    if committed && published {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("both Raft nodes commit the new membership and all peers see it");

            assert_eq!(
                request(&anchor_app, Method::PUT, &role_path, json!("relay"), None)
                    .await
                    .status(),
                StatusCode::UNAUTHORIZED,
            );
            assert_eq!(
                request(
                    &anchor_app,
                    Method::PUT,
                    &role_path,
                    json!("relay"),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::NO_CONTENT,
            );
            let anchor_owner = anchor.registry.authenticate(&anchor_token, now()).unwrap();
            let roster = anchor.registry.server_roster(&anchor_owner, now()).unwrap();
            assert!(
            roster
                .members
                .iter()
                .any(|entry| entry.id == witness.server_id() && entry.role == ServerRole::Relay)
        );
            let witness_owner = witness
                .registry
                .authenticate(&witness_dir.owner(), now())
                .unwrap();
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    server_membership::refresh(&witness).await;
                    let roster = witness
                        .registry
                        .server_roster(&witness_owner, now())
                        .unwrap();
                    if roster.members.iter().any(|entry| {
                        entry.id == witness.server_id() && entry.role == ServerRole::Relay
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("peer receives the committed role through the certified anchor");

            let invitation_response = request(
                &anchor_app,
                Method::POST,
                "/api/server-membership/invitations",
                json!({"role":"moderation"}),
                Some(&anchor_token),
            )
            .await;
            assert_eq!(invitation_response.status(), StatusCode::OK);
            let invitation: acheflow_media_api::access::Invitation = serde_json::from_slice(
                &axum::body::to_bytes(invitation_response.into_body(), 4096)
                    .await
                    .unwrap(),
            )
            .unwrap();

            let joined_response = request(
                &joined_app,
                Method::POST,
                "/api/server-membership/connection",
                json!({"coordinator_url":anchor_url,"code":invitation.code,"name":"New member"}),
                Some(&joined_dir.owner()),
            )
            .await;
            assert_eq!(joined_response.status(), StatusCode::OK);
            let joined_token = joined.registry.upstream().unwrap().token;
            let joined_id = joined.server_id();
            let check_membership = async |present| {
                tokio::time::timeout(Duration::from_secs(8), async {
                    loop {
                        for member in [&witness, &standby] {
                            server_membership::refresh(member).await;
                        }
                        let views = [
                            (&anchor, &anchor_dir),
                            (&witness, &witness_dir),
                            (&standby, &standby_dir),
                        ];
                        if views.iter().all(|(member, directory)| {
                            let owner = member
                                .registry
                                .authenticate(&directory.owner(), now())
                                .unwrap();
                            let roster = member.registry.server_roster(&owner, now()).unwrap();
                            roster.members.iter().any(|entry| {
                                entry.id == joined_id && entry.role == ServerRole::Moderation
                            }) == present
                        }) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .expect("all surviving nodes converge on the committed membership");
            };
            check_membership(true).await;

            let forbidden_removal = request(
                &anchor_app,
                Method::DELETE,
                &role_path,
                json!(null),
                Some(&anchor_token),
            )
            .await;
            assert_eq!(forbidden_removal.status(), StatusCode::CONFLICT);
            let removed = request(
                &anchor_app,
                Method::DELETE,
                &format!("/api/server-membership/members/{joined_id}"),
                json!(null),
                Some(&anchor_token),
            )
            .await;
            assert_eq!(removed.status(), StatusCode::NO_CONTENT);
            check_membership(false).await;
            let joined_access = joined
                .membership_link
                .client
                .get(&endpoint)
                .bearer_auth(&joined_token)
                .send()
                .await
                .unwrap();
            assert_eq!(joined_access.status(), StatusCode::UNAUTHORIZED);

            let standby_id = standby.server_id();
            let retire = format!("/api/server-membership/members/{standby_id}");
            assert_eq!(
                request(
                    &anchor_app,
                    Method::DELETE,
                    &retire,
                    json!(null),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::CONFLICT
            );
            let standby_anchor = format!("/api/server-membership/anchors/{standby_id}");
            assert_eq!(
                request(
                    &anchor_app,
                    Method::PUT,
                    &standby_anchor,
                    json!({"state":"disabled"}),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::NO_CONTENT
            );
            assert_eq!(
                request(
                    &anchor_app,
                    Method::DELETE,
                    &retire,
                    json!(null),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::CONFLICT
            );
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    server_membership::refresh(&witness).await;
                    let roster = witness
                        .registry
                        .server_roster(&witness_owner, now())
                        .unwrap();
                    if !roster.anchors.contains_key(&standby_id) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("witness uses the remaining anchor before the next change");
            let response = request(
                &anchor_app,
                Method::PUT,
                &format!("/api/server-membership/workspaces/{workspace}/voters"),
                json!({"expected_revision":1,"server_ids":[coordinator.server_id()]}),
                Some(&anchor_token),
            )
            .await;
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    server_membership::refresh(&witness).await;
                    server_membership::refresh(&standby).await;
                    let views = [
                        (&anchor, &anchor_dir),
                        (&witness, &witness_dir),
                        (&standby, &standby_dir),
                    ];
                    if views.iter().all(|(node, dir)| {
                        let owner = node.registry.authenticate(&dir.owner(), now()).unwrap();
                        let connection = node
                            .registry
                            .server_connection(&owner, now(), false)
                            .unwrap();
                        !connection.roster.unwrap().anchors.contains_key(&standby_id)
                            && connection.workspace_voters[workspace].server_ids
                                == [coordinator.server_id()]
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("all connected nodes see both topology changes");

            assert_eq!(
                request(
                    &anchor_app,
                    Method::DELETE,
                    &retire,
                    json!(null),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::NO_CONTENT
            );
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    server_membership::refresh(&witness).await;
                    let roster = witness
                        .registry
                        .server_roster(&witness_owner, now())
                        .unwrap();
                    if !roster.members.iter().any(|entry| entry.id == standby_id) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("remaining peer sees the retired server removed");
            let standby_token = standby.registry.upstream().unwrap().token;
            let response = witness
                .membership_link
                .client
                .get(&endpoint)
                .bearer_auth(standby_token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

            let (routes, genesis) = witness.registry.quorum_routing(&group).unwrap();
            assert!(!group.permits_voter(&routes, &genesis, &standby_id));
            assert!(group.active_learner(&routes, &standby_id).is_none());
            assert_eq!(next.certificate.receipts.len(), 2);
            let earlier_term = next.readiness.term;
            raft.runtime_config().elect(false);
            raft.runtime_config().heartbeat(false);
            follower.runtime_config().elect(true);
            follower
                .wait(Some(Duration::from_secs(12)))
                .current_leader(
                    witness.server_id(),
                    "the remaining anchor wins the next election",
                )
                .await
                .unwrap();

            let successor = tokio::time::timeout(Duration::from_secs(14), async {
                loop {
                    server_membership::refresh(&anchor).await;
                    if let Some(publication) = witness.directory_recovery.publication()
                        && publication.readiness.term > earlier_term
                        && anchor.registry.upstream().unwrap().recovery_route()
                            == Some((witness.server_id().as_str(), witness_url.as_str()))
                    {
                        break publication;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the current voters certify the new leader and peers follow it");
            assert!(
                successor
                    .certificate
                    .verifies(&successor.checkpoint, &successor.readiness)
            );
            assert_eq!(successor.readiness.voter_authorizations.len(), 1);
            let certified: std::collections::BTreeSet<_> = successor
                .certificate
                .receipts
                .iter()
                .map(|receipt| receipt.voter.clone())
                .collect();
            assert_eq!(certified, [anchor.server_id(), witness.server_id()].into());
            let mut missing_voter = successor.certificate.clone();
            missing_voter.receipts.pop();
            assert!(!missing_voter.verifies(&successor.checkpoint, &successor.readiness));
            let mut missing_transition = successor.readiness.clone();
            missing_transition.voter_authorizations.clear();
            assert!(
                !successor
                    .certificate
                    .verifies(&successor.checkpoint, &missing_transition)
            );

            assert_eq!(
                request(
                    &anchor_app,
                    Method::PUT,
                    &role_path,
                    json!("live"),
                    Some(&anchor_token)
                )
                .await
                .status(),
                StatusCode::SERVICE_UNAVAILABLE,
            );
            let response = request(
                &witness_app,
                Method::PUT,
                &role_path,
                json!("moderation"),
                Some(&witness_dir.owner()),
            )
            .await;
            let response_status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(
                response_status,
                StatusCode::NO_CONTENT,
                "{}",
                String::from_utf8_lossy(&body)
            );
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    server_membership::refresh(&anchor).await;
                    let roster = anchor.registry.server_roster(&anchor_owner, now()).unwrap();
                    if roster.members.iter().any(|entry| {
                        entry.id == witness.server_id() && entry.role == ServerRole::Moderation
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the previous leader reads the new leader's committed registry change");
            stop_witness.cancel();
            witness_down.notified().await;
            stop.cancel();
            next
        };
    let serve_follower = async {
        start_follower.notified().await;
        let result =
            directory_quorum::serve(&witness, &group, &follower, &follower_relay, &stop_witness)
                .await;
        witness_down.notify_one();
        result
    };
    let (next, relay_result, follower_result) = tokio::join!(
        verify,
        directory_quorum::serve(&anchor, &group, &raft, &relay, &stop),
        serve_follower,
    );
    relay_result.unwrap();
    follower_result.unwrap();
    raft.shutdown().await.unwrap();
    follower.shutdown().await.unwrap();
    drop(follower);
    drop(follower_relay);
    witness_http.cancel();
    witness_task.await.unwrap();
    close_store(witness, "witness").await;
    let (witness, _) = open(&witness_dir, "witness");
    let recovered = witness.registry.upstream().unwrap();
    assert!(recovered.roster.as_ref().unwrap().directory_writes_sealed);
    assert_eq!(
        recovered.recovery_route(),
        Some((witness.server_id().as_str(), witness_url.as_str()))
    );
    assert_eq!(recovered.endpoint, coord_url);
    assert!(
        witness
            .registry
            .accept_recovered_directory(&witness_token, &anchor.server_id(), &anchor_url, next,)
            .is_err()
    );
    let owner = witness
        .registry
        .authenticate(&witness_dir.owner(), now())
        .unwrap();
    let roster = witness.registry.server_roster(&owner, now()).unwrap();
    let voters = &roster.directory_voter_history.last().unwrap().voters;
    assert_eq!(voters.revision, bootstrap.revision + 1);
    assert_eq!(voters.server_ids.len(), 2);
    assert!(voters.server_ids.contains(&anchor.server_id()));
    assert!(voters.server_ids.contains(&witness.server_id()));

    assert!(
        roster
            .members
            .iter()
            .any(|entry| entry.id == witness.server_id() && entry.role == ServerRole::Moderation)
    );
    drop(coord_app);
    close_store(coordinator, "coordinator").await;
    let (reopened, restarted_app) = open(&coord_dir, "coordinator");
    let owner_token = coord_dir.owner();
    let owner = reopened.registry.authenticate(&owner_token, now()).unwrap();
    assert!(
        reopened
            .registry
            .server_roster(&owner, now())
            .unwrap()
            .directory_writes_sealed
    );
    assert_eq!(
        request(
            &restarted_app,
            Method::PUT,
            server_membership::DIRECTORY_CHANGE_PATH,
            json!({
                "expected_revision": bootstrap.revision,
                "server_ids": [anchor.server_id(), witness.server_id()],
            }),
            Some(&owner_token),
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    assert_eq!(
        request(
            &restarted_app,
            Method::POST,
            "/api/server-membership/invitations",
            json!({"role":"live"}),
            Some(&owner_token),
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    assert_eq!(
        request(
            &restarted_app,
            Method::PUT,
            &role_path,
            json!("moderation"),
            Some(&owner_token)
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );
    let (roster, _, _) = reopened.registry.peer_roster(&witness_token, 8).unwrap();
    assert!(roster.directory_writes_sealed);
    anchor_task.abort();
    standby_task.abort();
}

mod discovery;
type TestMember = (Directory, Arc<Access>);
async fn workspace_network() -> ([TestMember; 4], JoinHandle<()>) {
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    let (anchor_dir, anchor, anchor_app) = node("other");
    let (leader_dir, leader, _) = node("live");
    let (worker_dir, worker, _) = node("live");
    let (origin_dir, origin, _) = node("live");
    let (url, anchor_task) = serve(anchor_app).await;
    let owner = anchor
        .registry
        .authenticate(&anchor_dir.owner(), now())
        .unwrap();
    let leader_id = leader.server_id();
    let worker_id = worker.server_id();
    let mut server_ids = vec![leader_id, worker_id];
    server_ids.sort();
    for (dir, peer) in [
        (&leader_dir, &leader),
        (&worker_dir, &worker),
        (&origin_dir, &origin),
    ] {
        join(&anchor, &owner, &url, dir, peer).await;
    }
    for peer in [&leader, &worker, &origin] {
        server_membership::refresh(peer).await;
    }
    anchor
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&url), now())
        .unwrap();
    anchor
        .registry
        .set_workspace_voters(
            &owner,
            "live",
            Some("other"),
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids,
            },
            now(),
        )
        .unwrap();
    for peer in [&leader, &worker, &origin] {
        server_membership::refresh(peer).await;
        refresh(peer).await;
    }
    for peer in [&leader, &worker, &origin] {
        refresh(peer).await;
    }
    refresh(&anchor).await;
    let nodes = [
        (&leader_dir, &leader),
        (&worker_dir, &worker),
        (&origin_dir, &origin),
    ];
    for (dir, local) in nodes {
        let owner = local.registry.authenticate(&dir.owner(), now()).unwrap();
        for (remote_dir, remote) in nodes {
            if remote.server_id() == local.server_id() {
                continue;
            }
            let peer = remote
                .registry
                .authenticate(&remote_dir.owner(), now())
                .unwrap();
            local
                .registry
                .link(
                    &owner,
                    registry::links::Link {
                        server_id: peer.server_id,
                        user_id: peer.user.id,
                        project_id: test_project(),
                        local_user: Some(owner.user.id.clone()),
                    },
                    now(),
                )
                .unwrap();
        }
    }

    (
        [
            (anchor_dir, anchor),
            (leader_dir, leader),
            (worker_dir, worker),
            (origin_dir, origin),
        ],
        anchor_task,
    )
}

#[tokio::test]
async fn workspace_chat_routes_via_anchor_and_rechecks_assignment_at_the_worker() {
    use crate::access::{remote_chat, workspace_quorum};
    use acheflow_extension_api::client_execution::{
        CLIENT_EXECUTION_VERSION, Capability, CapabilityGrant, ClientAction, ClientRegistration,
        Connection, ExecutionOutcome, ExecutionReceipt,
    };
    use acheflow_media_api::{
        control::{ControlAction, ControlRequest},
        remote_chat::SendRequest,
        server_workspace::{SavedExecutorRules, SharedExecutorRules},
    };
    use tokio_util::sync::CancellationToken;

    let (
        [
            (_anchor_dir, anchor),
            (leader_dir, leader),
            (worker_dir, worker),
            (origin_dir, origin),
        ],
        anchor_task,
    ) = workspace_network().await;
    let stop = CancellationToken::new();
    let candidates = [leader, worker];
    let raft = candidates
        .each_ref()
        .map(|peer| tokio::spawn(workspace_quorum::sync(peer.clone(), stop.clone())));
    let (leader, worker, mut assignment) = tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            for (index, peer) in candidates.iter().enumerate() {
                if workspace_quorum::writable(peer) == Some(true) {
                    let follower = &candidates[1 - index];
                    if workspace_quorum::chat_leader_hint(follower, "live").as_deref()
                        == Some(peer.server_id().as_str())
                        && let Ok(assignment) = workspace_quorum::save_assignments(
                            peer,
                            workspace_quorum::Assignments {
                                project_id: test_project(),
                                workspace_id: "live".into(),
                                revision: 0,
                                executors: BTreeMap::from([(
                                    "chat.send".into(),
                                    follower.server_id(),
                                )]),
                            },
                        )
                        .await
                    {
                        return (peer.clone(), follower.clone(), assignment);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("workspace voters committed the initial chat assignment");
    let leader_id = leader.server_id();
    let worker_id = worker.server_id();
    let rules = SharedExecutorRules::Restricted {
        grants: vec![
            CapabilityGrant {
                provider: "fixture".into(),
                account_id: "worker-account".into(),
                channel_id: "channel".into(),
                capabilities: [Capability::ChatSend].into(),
            },
            CapabilityGrant {
                provider: "fixture".into(),
                account_id: "native-account".into(),
                channel_id: "channel".into(),
                capabilities: [Capability::InteractionTrigger].into(),
            },
        ],
    };
    workspace_quorum::save_rules(
        &leader,
        SavedExecutorRules {
            project_id: test_project(),
            workspace_id: "live".into(),
            revision: 0,
            rules: rules.clone(),
        },
    )
    .await
    .unwrap();
    let group = worker.registry.workspace_group("live").unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while worker
            .workspace_authority
            .cached_rules(&group, &test_project())
            != rules
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("worker applied the shared chat grant");
    for peer in [&leader, &worker, &origin] {
        server_membership::refresh(peer).await;
        refresh(peer).await;
    }

    let executor = "server-chat-worker";
    worker.host.snapshot(0, 0);
    worker
        .host
        .client_execution
        .lock()
        .unwrap()
        .register_server(
            "live",
            executor,
            ClientRegistration {
                version: CLIENT_EXECUTION_VERSION,
                generation: 1,
                connections: vec![Connection {
                    id: "worker-connection".into(),
                    provider: "fixture".into(),
                    account_id: "worker-account".into(),
                    channel_id: "channel".into(),
                    channel_label: None,
                    player_url: None,
                    stream_id: None,
                    capabilities: [Capability::ChatSend].into(),
                }],
            },
            now(),
        )
        .unwrap();

    let inbox = |recipient: &Arc<Access>| {
        let recipient = recipient.clone();
        let anchor = anchor.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let has_packet = anchor
                        .anchor_transport
                        .mailbox
                        .lock()
                        .unwrap()
                        .packets
                        .iter()
                        .any(|packet| packet.header.recipient_id == recipient.server_id());
                    if has_packet {
                        poll_inbox(&recipient).await;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("request or response relayed by anchor");
        }
    };
    // Editors share the layout through the voter leader, independently of
    // the chat assignment and of the project installed on the worker.
    let (leader_key, worker_key) = if leader.server_id() == candidates[0].server_id() {
        (leader_dir.owner(), worker_dir.owner())
    } else {
        (worker_dir.owner(), leader_dir.owner())
    };
    let leader_app = leader.protect(leader.routes());
    let worker_app = worker.protect(worker.routes());
    let edit = |operation: Value| json!({"workspace_id":"live","version":1,"operation":operation});
    let save = |project: Value, revision: u64| {
        edit(json!({"operation":"save","project":project,"expected_revision":revision}))
    };
    let path = catalog::PATH;
    use acheflow_media_api::workspace::{Orientation, Resolution};
    let runtime = &worker.host.runtime;
    let _shutdown = runtime.shutdown.clone().drop_guard();
    let mut pinned = runtime.saved_state().1.unwrap();
    pinned.horizontal.base = Resolution {
        width: 320,
        height: 240,
    };
    pinned.add_source();
    pinned.sources[0].id = 2;
    let scene = pinned.add_scene(Orientation::Horizontal);
    pinned.set_active(Orientation::Horizontal, Some(scene));
    let poll_media = || {
        let peers = [leader.clone(), worker.clone()];
        async move {
            loop {
                for peer in &peers {
                    poll_inbox(peer).await;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    };
    let start = crate::live::start(
        State(runtime.clone()),
        Json(acheflow_media_api::live::StartRequest {
            workspace: pinned,
            formats: vec![Orientation::Horizontal],
            preview_only: true,
            output: None,
        }),
    );
    tokio::select! {
        result = start => { let _ = result.unwrap(); },
        _ = poll_media() => unreachable!(),
    }
    let pinned_revision = runtime.saved_state().0;
    let mut local = leader.host.runtime.saved_state().1.unwrap();
    local.add_source();
    local.horizontal.base = Resolution {
        width: 320,
        height: 240,
    };
    let shared_scene = local.add_scene(Orientation::Horizontal);
    local.scenes[0].name = "Shared scene".into();
    local.add_layer(shared_scene, 1);
    let secret = local.sources[0].key.clone();
    *leader.host.runtime.workspace.write().unwrap() = Some(local);
    let publish = edit(
        json!({"operation":"publish","project_id":test_project(),"local_revision":leader.host.runtime.saved_state().0}),
    );
    let created = request(&leader_app, Method::POST, path, publish, Some(&leader_key)).await;
    assert_eq!(created.status(), 200, "{:?}", read(created).await);
    let initial = read(created).await;
    assert!(!initial.to_string().contains(&secret));
    assert_eq!(initial["bindings"][0]["selected"], 1);
    let mut project = initial["selected"]["project"].clone();
    let revision = initial["revision"].as_u64().unwrap();
    let via_worker = |path: &'static str, body: Value| {
        let app = worker_app.clone();
        let key = worker_key.clone();
        let poll = poll_media();
        async move {
            tokio::select! {
                result = request(&app, Method::POST, path, body, Some(&key)) => result,
                _ = poll => unreachable!(),
            }
        }
    };
    let remote = |body: Value| async { read(via_worker(path, body).await).await };
    let open = edit(json!({"operation":"open","project_id":test_project()}));
    assert_eq!(
        request(&worker_app, Method::POST, path, open.clone(), None)
            .await
            .status(),
        401
    );
    let mut restricted = worker.registry.authenticate(&worker_key, now()).unwrap();
    restricted.device.permissions.clear();
    let denied = chat::Request::Catalog {
        actor: Box::new(restricted),
        operation: acheflow_media_api::server_workspace::CatalogOperation::List,
    };
    let recipient_id = leader.server_id();
    let result = chat::call(&worker, "live", &recipient_id, denied).await;
    assert!(matches!(
        result,
        Ok(chat::Response::Rejected { status: 403 })
    ));
    let opened = remote(open.clone()).await;
    assert_eq!(opened["selected"], initial["selected"]);
    assert_eq!(opened["bindings"][0]["required"], true);
    assert!(opened["bindings"][0]["selected"].is_null());
    project["name"] = json!("Remote edit");
    let changed = remote(save(json!(project), revision)).await;
    assert!(changed["revision"].as_u64().unwrap() > revision);
    assert_eq!(
        request(
            &leader_app,
            Method::POST,
            path,
            save(json!(project), revision),
            Some(&leader_key)
        )
        .await
        .status(),
        409
    );
    runtime.stop().await;
    let preview = |revision: u64, input: u32| {
        json!({
            "workspace_id":"live","project_id":test_project(),"revision":revision,
            "local_revision":pinned_revision,"scene_id":shared_scene,
            "bindings":[{"source_id":1,"local_source_id":input}]
        })
    };
    let updated = changed["revision"].as_u64().unwrap();
    assert_eq!(
        via_worker(catalog::PREVIEW, preview(revision, 2))
            .await
            .status(),
        409
    );
    assert_eq!(
        via_worker(catalog::PREVIEW, preview(updated, 9))
            .await
            .status(),
        422
    );
    let started = via_worker(catalog::PREVIEW, preview(updated, 2)).await;
    assert_eq!(started.status(), 200, "{:?}", read(started).await);
    let info = read(started).await;
    assert_eq!(info["revision"], updated);
    let frame = json!({"workspace_id":"live","server_id":worker.server_id(),"project_id":info["project_id"],"run_id":info["run_id"]});
    assert_eq!(
        request(&leader_app, Method::POST, media::PATH, frame.clone(), None)
            .await
            .status(),
        401
    );
    let (response, ()) = tokio::join!(
        request(
            &leader_app,
            Method::POST,
            media::PATH,
            frame,
            Some(&leader_key)
        ),
        async {
            inbox(&worker).await;
            inbox(&leader).await;
        }
    );
    assert_eq!(response.status(), 200);
    let bytes = to_bytes(response.into_body(), MAX_PAYLOAD).await.unwrap();
    let image = image::load_from_memory(&bytes).unwrap();
    assert!(image.width() <= 320 && image.height() <= 180);
    {
        let formats = runtime.formats.lock().await;
        let pin = formats[0].pinned.as_ref().unwrap();
        assert_eq!(pin.inputs.len(), 1);
        assert!(Arc::ptr_eq(
            &pin.inputs[&1],
            &runtime.inputs.lock().unwrap()[&2]
        ));
        assert!(pin.workspace.horizontal.outputs.is_empty());
    }
    project["scenes"][0]["name"] = json!("Next revision");
    let newer = remote(save(project.clone(), updated)).await;
    assert_eq!(newer["preview"], info);
    project["project_id"] = json!("b".repeat(64));
    assert_eq!(
        via_worker(path, save(json!(project), 0)).await.status(),
        403
    );
    let owner = leader.registry.authenticate(&leader_key, now()).unwrap();
    let peer = worker.registry.authenticate(&worker_key, now()).unwrap();
    leader
        .registry
        .link(
            &owner,
            registry::links::Link {
                server_id: peer.server_id,
                user_id: peer.user.id,
                project_id: "b".repeat(64).try_into().unwrap(),
                local_user: Some(owner.user.id.clone()),
            },
            now(),
        )
        .unwrap();
    let second = remote(save(json!(project), 0)).await;
    assert_eq!(second["entries"].as_array().unwrap().len(), 2);
    assert_eq!(second["preview"], info);
    assert_eq!(remote(open).await["selected"], newer["selected"]);
    let (after, active) = runtime.saved_state();
    assert_eq!(after, pinned_revision);
    assert_eq!(active.unwrap().project_id, test_project());
    assert_eq!(
        runtime.status().await.formats[0]
            .applied_scene
            .as_ref()
            .unwrap()
            .name,
        "Shared scene"
    );
    let stop_body = |run: Value| json!({"workspace_id":"live","run_id":run});
    assert_eq!(
        via_worker(catalog::STOP, stop_body(json!("stale")))
            .await
            .status(),
        409
    );
    assert_eq!(
        via_worker(catalog::STOP, stop_body(info["run_id"].clone()))
            .await
            .status(),
        200
    );
    assert!(runtime.formats.lock().await.is_empty());
    let exchange = |peer: &Arc<Access>, recipient: &Arc<Access>| {
        let peer = peer.clone();
        let request = inbox(recipient);
        let reply = inbox(&peer);
        async move {
            let task = tokio::spawn(async move { remote_chat::refresh(&peer).await });
            request.await;
            reply.await;
            task.await.unwrap();
        }
    };
    exchange(&worker, &leader).await;
    let mut first_candidate = [&leader, &worker];
    first_candidate.sort_by_key(|peer| peer.server_id());
    exchange(&origin, first_candidate[0]).await;
    if first_candidate[0].server_id() != leader_id {
        exchange(&origin, &leader).await;
    }
    let sender = remote_chat::directory(&origin, "live", &test_project())
        .pop()
        .expect("assigned worker advertised");
    let route = sender.sender.route.as_ref().unwrap();
    assert_eq!(route.coordinator_id, leader_id);
    assert_eq!(route.server_id, worker_id);
    assert!(remote_chat::directory(&anchor, "other", &test_project()).is_empty());

    for stale in [false, true] {
        let command = SendRequest {
            request_id: format!("{}:{}", now(), if stale { "stale" } else { "current" }),
            target: sender.target.clone(),
            sender: sender.sender.clone(),
            text: "send through workspace leader".into(),
        };
        assert!(
            remote_chat::queue(
                &origin,
                Some(
                    &origin
                        .registry
                        .authenticate(&origin_dir.owner(), now())
                        .unwrap()
                ),
                "live",
                &test_project(),
                command
            )
            .unwrap()
        );
        exchange(&origin, &leader).await;
        let worker_poll = tokio::spawn({
            let worker = worker.clone();
            async move { remote_chat::refresh(&worker).await }
        });
        inbox(&leader).await;
        {
            let mailbox = anchor.anchor_transport.mailbox.lock().unwrap();
            let packet = mailbox
                .packets
                .iter()
                .find(|packet| packet.header.recipient_id == worker_id)
                .unwrap();
            let payload = worker.anchor_transport.identity.open(packet).unwrap();
            let reply: Value =
                serde_json::from_slice(payload.strip_prefix(chat::PREFIX).unwrap()).unwrap();
            assert_eq!(
                reply["reply"]["page"]["take"][0]["assignment_revision"],
                assignment.revision
            );
        }
        if stale {
            assignment
                .executors
                .insert("chat.send".into(), leader_id.clone());
            workspace_quorum::save_assignments(&leader, assignment.clone())
                .await
                .unwrap();
        }
        inbox(&worker).await;
        inbox(&leader).await;
        inbox(&worker).await;
        tokio::select! {r=worker_poll=>r.unwrap(),_=async{loop{poll_inbox(&origin).await;poll_inbox(&worker).await;tokio::time::sleep(Duration::from_millis(20)).await;}}=>unreachable!()}
        let claimed = worker
            .host
            .client_execution
            .lock()
            .unwrap()
            .claim("live", executor, 1, 10, now())
            .unwrap();
        assert_eq!(claimed.len(), usize::from(!stale));
        if let Some(claim) = claimed.first() {
            worker
                .host
                .client_execution
                .lock()
                .unwrap()
                .report(
                    "live",
                    executor,
                    1,
                    ExecutionReceipt {
                        instruction_id: claim.instruction.id.clone(),
                        lease: claim.lease,
                        outcome: ExecutionOutcome::Sent,
                        external_id: None,
                    },
                    now(),
                )
                .unwrap();
        }
    }
    worker
        .host
        .services
        .lock()
        .unwrap()
        .integrations
        .configure_interaction(
            "acheflow",
            acheflow_extension_api::integration::Interaction {
                id: "launch".into(),
                label: "Launch".into(),
                enabled: true,
                action: None,
            },
        )
        .unwrap();
    let client = "native-fixture";
    worker
        .host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .client_capabilities = vec![CapabilityGrant {
        provider: "fixture".into(),
        account_id: "native-account".into(),
        channel_id: "channel".into(),
        capabilities: [Capability::InteractionTrigger].into(),
    }];
    worker.host.snapshot(0, 0);
    worker
        .host
        .client_execution
        .lock()
        .unwrap()
        .register(
            "live",
            client,
            ClientRegistration {
                version: CLIENT_EXECUTION_VERSION,
                generation: 1,
                connections: vec![Connection {
                    id: "client-interaction".into(),
                    provider: "fixture".into(),
                    account_id: "native-account".into(),
                    channel_id: "channel".into(),
                    channel_label: None,
                    player_url: None,
                    stream_id: None,
                    capabilities: [Capability::InteractionTrigger].into(),
                }],
            },
            now(),
        )
        .unwrap();
    let mut handler_events = worker.host.events.subscribe();
    let mut origin_events = origin.host.events.subscribe();
    for _ in 0..3 {
        exchange(&worker, &leader).await;
    }
    exchange(&origin, &leader).await;
    for (id, native) in [("acheflow:launch", false), ("fixture:launch", true)] {
        let state = origin.host.snapshot(0, 0);
        let mut destination = state
            .interaction_executors
            .into_iter()
            .find(|offer| offer.supports(id) && offer.target.client.is_some() == native)
            .expect("matching interaction executor advertised")
            .target;
        assert_eq!(destination.route.as_ref().unwrap().server_id, worker_id);
        let request_id = format!(
            "{}:{}",
            now(),
            if native {
                "client-interaction"
            } else {
                "server-interaction"
            }
        );
        if let Some(target) = destination.client.as_mut() {
            target.generation += 1;
            assert!(
                origin
                    .host
                    .execute(ControlRequest {
                        project_id: state.project_id.clone().unwrap(),
                        workspace_id: "live".into(),
                        expected_revision: state.revision,
                        request_id: format!("{}:stale-generation", now()),
                        action: ControlAction::TriggerInteractionOn {
                            id: id.into(),
                            executor: destination.clone()
                        },
                    })
                    .await
                    .is_err()
            );
            destination.client.as_mut().unwrap().generation -= 1;
        }
        let request = ControlRequest {
            project_id: state.project_id.clone().unwrap(),
            workspace_id: "live".into(),
            expected_revision: origin.host.snapshot(0, 0).revision,
            request_id,
            action: ControlAction::TriggerInteractionOn {
                id: id.into(),
                executor: destination,
            },
        };
        let actor = origin
            .registry
            .authenticate(&origin_dir.owner(), now())
            .unwrap();
        for _ in 0..2 {
            origin
                .host
                .execute_while(request.clone(), Some(&actor), || true)
                .await
                .unwrap();
        }
        exchange(&origin, &leader).await;
        let worker_poll = tokio::spawn({
            let worker = worker.clone();
            async move { remote_chat::refresh(&worker).await }
        });
        inbox(&leader).await;
        inbox(&worker).await;
        inbox(&leader).await;
        inbox(&worker).await;
        tokio::select! {r=worker_poll=>r.unwrap(),_=async{loop{poll_inbox(&origin).await;poll_inbox(&worker).await;tokio::time::sleep(Duration::from_millis(20)).await;}}=>unreachable!()}
        let mut events = 0;
        while let Ok(event) = handler_events.try_recv() {
            if event["name"] == "interaction.triggered" {
                assert_eq!(event["event"]["id"], id);
                events += 1;
            }
        }
        assert_eq!(events, usize::from(!native));
        while let Ok(event) = origin_events.try_recv() {
            assert_ne!(event["name"], "interaction.triggered");
        }
        {
            let mut registry = worker.host.client_execution.lock().unwrap();
            let instructions = registry.claim("live", client, 1, 10, now()).unwrap();
            assert_eq!(instructions.len(), usize::from(native));
            if let Some(instruction) = instructions.first() {
                assert_eq!(
                    instruction.instruction.action,
                    ClientAction::TriggerInteraction { id: id.into() }
                );
            }
            assert!(
                registry
                    .claim("live", executor, 1, 10, now())
                    .unwrap()
                    .is_empty()
            );
        }
        if !native {
            exchange(&worker, &leader).await;
            exchange(&origin, &leader).await;
        }
    }

    // Reconnect through a non-voter with no previous in-memory catalog or leader hint.
    drop(origin);
    let (observer, app) = open_catalog(&origin_dir.path(), "live");
    server_membership::refresh(&observer).await;
    refresh(&observer).await;
    // A restarted transport has a fresh identity. Resume the normal directory
    // refresh on both voters before they accept messages from the new key.
    for voter in first_candidate {
        refresh(voter).await;
    }
    assert!(!workspace_quorum::running(&observer));
    let lookup = edit(json!({"operation":"open","project_id":test_project()}));
    let token = origin_dir.owner();
    let response = tokio::select! {
        result = request(&app, Method::POST, path, lookup, Some(&token)) => result,
        _ = async {
            loop {
                for peer in [&worker, &leader, &observer] {
                    poll_inbox(peer).await;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        } => unreachable!(),
    };
    assert_eq!(response.status(), 200);
    let recovered = read(response).await;
    assert_eq!(recovered["selected"], newer["selected"]);
    assert!(recovered["preview"].is_null());
    assert!(
        observer
            .host
            .runtime
            .saved_state()
            .1
            .unwrap()
            .sources
            .is_empty()
    );
    stop.cancel();
    for task in raft {
        task.await.unwrap();
    }
    anchor_task.abort();
}

#[tokio::test]
async fn workspace_authority_recovers_rules_and_assignments_without_crossing_workspaces() {
    use super::super::{project_transfer, remote_chat, workspace_quorum};
    use acheflow_media_api::{
        control::{ChatSender, ChatSenderRef},
        remote_chat::{
            Exchange, ExchangePage, InteractionExecutor, InteractionRequest, InteractionTarget,
            Report, SendOutcome, SendRequest, VERSION, WorkspaceCommand,
        },
        server_membership::SetWorkspaceVoters,
    };
    use tokio_util::sync::CancellationToken;

    async fn exchange(leader: &Access, actor: &str, request: Exchange) -> ExchangePage {
        let mut roster = leader.registry.anchor_roster().unwrap();
        roster.coordinator_id = leader.server_id();
        remote_chat::anchored_exchange(leader, actor, &roster, request)
            .await
            .unwrap()
    }

    let (other_dir, other, other_app) = node("other");
    let (first_dir, first, first_app) = node("live");
    let (second_dir, second, second_app) = node("live");
    let (third_dir, third, third_app) = node("live");
    let (candidate_dir, candidate, candidate_app) = node("live");
    let (anchor, anchor_task) = serve(other_app.clone()).await;
    let other_token = other_dir.owner();
    let owner = other.registry.authenticate(&other_token, now()).unwrap();
    let members = [
        (&first_dir, &first, &first_app),
        (&second_dir, &second, &second_app),
        (&third_dir, &third, &third_app),
    ];
    for (dir, member, _) in members {
        join(&other, &owner, &anchor, dir, member).await;
    }
    join(&other, &owner, &anchor, &candidate_dir, &candidate).await;
    for (_, member, _) in members {
        server_membership::refresh(member).await;
    }
    other
        .registry
        .set_server_anchor(&owner, &other.server_id(), Some(&anchor), now())
        .unwrap();
    for (workspace, server_ids) in [
        ("other", vec![other.server_id()]),
        (
            "live",
            members
                .iter()
                .map(|(_, node, _)| node.server_id())
                .collect(),
        ),
    ] {
        other
            .registry
            .set_workspace_voters(
                &owner,
                workspace,
                Some("other"),
                SetWorkspaceVoters {
                    expected_revision: 0,
                    server_ids,
                },
                now(),
            )
            .unwrap();
    }
    for (_, member, _) in members {
        server_membership::refresh(member).await;
    }

    server_membership::refresh(&candidate).await;
    let candidate_stop = CancellationToken::new();
    let candidate_task = tokio::spawn(workspace_quorum::sync(
        candidate.clone(),
        candidate_stop.clone(),
    ));
    let other_stop = CancellationToken::new();
    let other_task = tokio::spawn(workspace_quorum::sync(other.clone(), other_stop.clone()));
    let mut tasks: Vec<_> = members
        .iter()
        .map(|(_, member, _)| {
            let stop = CancellationToken::new();
            let task = tokio::spawn(workspace_quorum::sync((*member).clone(), stop.clone()));
            (stop, Some(task))
        })
        .collect();
    let assignment_path = project_transfer::ASSIGNMENTS;
    let rules_path = project_transfer::RULES;
    let target = second.server_id();
    let other_target = other.server_id();
    let initial = json!({"workspace_id":"live","project_id":test_project(),"revision":0,"executors":{"chat.send":target}});
    let independent = json!({"workspace_id":"other","project_id":test_project(),"revision":0,"executors":{"chat.send":other_target}});
    let other_saved = tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            let response = request(
                &other_app,
                Method::PUT,
                assignment_path,
                independent.clone(),
                Some(&other_token),
            )
            .await;
            if response.status().is_success() {
                break read(response).await;
            }
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the independent workspace elects its own leader");

    let write = |body: Value, excluded: Option<usize>| async move {
        tokio::time::timeout(Duration::from_secs(26), async {
            loop {
                for (index, (dir, _, app)) in members.iter().enumerate() {
                    if excluded == Some(index) {
                        continue;
                    }
                    let response = request(
                        app,
                        Method::PUT,
                        assignment_path,
                        body.clone(),
                        Some(&dir.owner()),
                    )
                    .await;
                    if response.status().is_success() {
                        return (index, read(response).await);
                    }
                    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the live workspace elects a leader and commits the assignment")
    };
    let (first_leader, assignments) = write(initial.clone(), None).await;
    let (dir, leader, app) = members[first_leader];
    assert_eq!(
        workspace_quorum::chat_dispatch(leader, "live")
            .await
            .unwrap()
            .assigned_server,
        Some(target.clone())
    );
    assert_eq!(
        workspace_quorum::chat_dispatch(&other, "other")
            .await
            .unwrap()
            .assigned_server,
        Some(other_target.clone())
    );
    assert!(
        workspace_quorum::chat_dispatch(&other, "live")
            .await
            .is_err()
    );
    let token = dir.owner();
    let rules_request = json!({
        "workspace_id":"live","project_id":test_project(),"revision":0,
        "rules":{"mode":"restricted","grants":[{
            "provider":"fixture","account_id":"test-account","channel_id":"test-channel",
            "capabilities":["chat.send"]
        }]}
    });
    let response = request(
        app,
        Method::PUT,
        rules_path,
        rules_request.clone(),
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let initial_rules = read(response).await;
    assert_eq!(initial_rules["rules"], rules_request["rules"]);
    // A project switch preserves quorum membership, but not execution authority.
    let second_project = acheflow_media_api::server_workspace::ProjectId::new();
    let switch = |id| {
        leader
            .host
            .runtime
            .workspace
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .project_id = id;
    };
    switch(second_project.clone());
    let isolated = workspace_quorum::chat_dispatch(leader, "live")
        .await
        .unwrap();
    assert_eq!(isolated.project_id, second_project);
    assert_eq!(isolated.revision, 0);
    assert!(isolated.assigned_server.is_none());
    assert!(isolated.rules.grants().unwrap().is_empty());
    assert_eq!(
        request(
            app,
            Method::PUT,
            assignment_path,
            initial.clone(),
            Some(&token)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            app,
            Method::PUT,
            rules_path,
            rules_request.clone(),
            Some(&token)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let mut second_assignment = initial.clone();
    second_assignment["project_id"] = json!(second_project);
    second_assignment["executors"] = json!({"interaction.trigger":target});
    let changed = request(
        app,
        Method::PUT,
        assignment_path,
        second_assignment,
        Some(&token),
    )
    .await;
    assert_eq!(changed.status(), StatusCode::OK);
    let mut second_rules = rules_request.clone();
    second_rules["project_id"] = json!(second_project);
    second_rules["rules"] = json!({"mode":"local"});
    assert_eq!(
        request(app, Method::PUT, rules_path, second_rules, Some(&token))
            .await
            .status(),
        StatusCode::OK
    );
    let isolated = workspace_quorum::chat_dispatch(leader, "live")
        .await
        .unwrap();
    assert!(isolated.rules.is_local());
    assert_eq!(isolated.interaction_server.as_ref(), Some(&target));
    switch(test_project());
    let restored = workspace_quorum::chat_dispatch(leader, "live")
        .await
        .unwrap();
    assert_eq!(restored.assigned_server.as_ref(), Some(&target));
    assert!(restored.interaction_server.is_none());
    assert_eq!(json!(restored.rules), initial_rules["rules"]);
    assert_eq!(
        request(
            app,
            Method::PUT,
            assignment_path,
            independent.clone(),
            Some(&token)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(request(app, Method::PUT, assignment_path, json!({
        "workspace_id":"live","project_id":test_project(),"revision":assignments["revision"],"executors":{"chat.send":other_target}
    }), Some(&token)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        request(app, Method::PUT, assignment_path, initial, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut replicated = true;
            for (dir, _, app) in members {
                let response = request(
                    app,
                    Method::GET,
                    rules_path,
                    json!(null),
                    Some(&dir.owner()),
                )
                .await;
                replicated &=
                    response.status().is_success() && read(response).await == initial_rules;
            }
            if replicated {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("all live voters apply the same policy");

    let origin = candidate.server_id();
    let sender = ChatSender {
        target: "fixture:test-channel".into(),
        account_id: "test-account".into(),
        channel_label: None,
        server_name: None,
        server_owned: true,
        sender: ChatSenderRef {
            client_id: "server-fixture".into(),
            generation: 1,
            connection_id: "fixture-connection".into(),
            route: None,
        },
    };
    let packet = |senders, outgoing, reports, lookup| Exchange {
        confirmations: vec![],
        version: VERSION,
        project_id: test_project(),
        workspace_id: "live".into(),
        node_epoch: "fixture-epoch".into(),
        senders,
        outgoing,
        interaction_executors: Vec::new(),
        reports,
        lookup,
    };
    exchange(
        leader,
        &target,
        packet(vec![sender.clone()], vec![], vec![], vec![]),
    )
    .await;
    let directory = exchange(leader, &origin, packet(vec![], vec![], vec![], vec![])).await;
    let remote = directory.senders.first().unwrap();
    let mut sends = Vec::new();
    let mut receipts = Vec::new();
    for label in ["committed-result", "delayed-result"] {
        let send = SendRequest {
            request_id: format!("{}:{label}", now()),
            target: remote.target.clone(),
            sender: remote.sender.clone(),
            text: "workspace receipt fixture".into(),
        };
        let admitted = exchange(
            leader,
            &origin,
            packet(vec![], vec![send.clone().into()], vec![], vec![]),
        )
        .await;
        assert!(admitted.results.is_empty(), "command {label} was rejected");
        let mut handoff = exchange(
            leader,
            &target,
            packet(vec![sender.clone()], vec![], vec![], vec![]),
        )
        .await;
        let taken = handoff
            .take
            .pop()
            .expect("handoff committed by the original leader");
        let accepted = Report {
            id: taken.id,
            coordinator_id: leader.server_id(),
            node_epoch: "fixture-epoch".into(),
            outcome: None,
            replicated: true,
        };
        exchange(
            leader,
            &target,
            packet(vec![sender.clone()], vec![], vec![accepted.clone()], vec![]),
        )
        .await;
        let sent = Report {
            outcome: Some(SendOutcome::Sent {
                external_id: Some(label.into()),
            }),
            ..accepted
        };
        if sends.is_empty() {
            exchange(
                leader,
                &target,
                packet(vec![sender.clone()], vec![], vec![sent.clone()], vec![]),
            )
            .await;
        }
        receipts.push(sent);
        sends.push(send);
    }

    let offer = InteractionExecutor {
        target: InteractionTarget {
            route: None,
            client: None,
        },
        server_name: None,
        interactions: vec!["acheflow:failover".into()],
        connection: None,
    };
    let advertise = || Exchange {
        interaction_executors: vec![offer.clone()],
        ..packet(vec![], vec![], vec![], vec![])
    };
    exchange(leader, &target, advertise()).await;
    let directory = exchange(leader, &origin, packet(vec![], vec![], vec![], vec![])).await;
    let interaction = WorkspaceCommand::Interaction(InteractionRequest {
        request_id: format!("{}:interaction-failover", now()),
        interaction_id: "acheflow:failover".into(),
        executor: directory.interaction_executors[0].target.clone(),
    });
    exchange(
        leader,
        &origin,
        packet(vec![], vec![interaction.clone()], vec![], vec![]),
    )
    .await;
    let mut dispatched = exchange(leader, &target, advertise()).await;
    let assigned = dispatched
        .take
        .pop()
        .expect("interaction handoff committed before failover");
    assert_eq!(assigned.send, interaction);
    let accepted = Report {
        id: assigned.id,
        coordinator_id: leader.server_id(),
        node_epoch: "fixture-epoch".into(),
        outcome: None,
        replicated: true,
    };
    exchange(
        leader,
        &target,
        packet(vec![], vec![], vec![accepted.clone()], vec![]),
    )
    .await;

    let saved = request(app,Method::POST,catalog::PATH,json!({
        "version":1,"workspace_id":"live",
        "operation":{"operation":"publish","project_id":test_project(),"local_revision":leader.host.runtime.saved_state().0}
    }),Some(&token)).await;
    assert_eq!(saved.status(), 200);
    let saved = read(saved).await;
    tasks[first_leader].0.cancel();
    tasks[first_leader].1.take().unwrap().await.unwrap();
    let response = request(app, Method::PUT, rules_path, rules_request, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let replacement = members
        .iter()
        .enumerate()
        .find(|(index, (_, member, _))| *index != first_leader && member.server_id() != target)
        .unwrap()
        .1
        .1
        .server_id();
    let (successor, changed) = write(json!({
        "workspace_id":"live","project_id":test_project(),"revision":assignments["revision"],"executors":{"chat.send":replacement}
    }), Some(first_leader)).await;
    assert_ne!(successor, first_leader);
    assert_eq!(changed["executors"]["chat.send"], replacement);
    let (dir, member, app) = members[successor];
    let reopened = request(
        app,
        Method::POST,
        catalog::PATH,
        json!({
            "version":1,"workspace_id":"live",
            "operation":{"operation":"open","project_id":test_project()}
        }),
        Some(&dir.owner()),
    )
    .await;
    assert_eq!(reopened.status(), 200);
    assert_eq!(read(reopened).await["selected"], saved["selected"]);
    assert_eq!(
        workspace_quorum::chat_dispatch(member, "live")
            .await
            .unwrap()
            .assigned_server,
        Some(replacement.clone())
    );
    assert!(
        workspace_quorum::chat_dispatch(leader, "live")
            .await
            .is_err()
    );
    let lookup = sends
        .iter()
        .map(|send| send.request_id.clone())
        .collect::<Vec<_>>();
    let recovered = exchange(
        member,
        &origin,
        packet(vec![], vec![], vec![], lookup.clone()),
    )
    .await;
    assert_eq!(recovered.results.len(), 1);
    assert_eq!(recovered.results[0].request_id, lookup[0]);
    assert_eq!(
        Some(&recovered.results[0].outcome),
        receipts[0].outcome.as_ref()
    );
    let retried = exchange(
        member,
        &origin,
        packet(vec![], vec![sends[1].clone().into()], vec![], vec![]),
    )
    .await;
    assert!(retried.results.is_empty());
    assert!(
        exchange(
            member,
            &target,
            packet(vec![sender], vec![], vec![], vec![])
        )
        .await
        .take
        .is_empty()
    );
    exchange(
        member,
        &target,
        packet(vec![], vec![], vec![receipts[1].clone()], vec![]),
    )
    .await;
    let recovered = exchange(member, &origin, packet(vec![], vec![], vec![], lookup)).await;
    assert_eq!(
        recovered
            .results
            .into_iter()
            .map(|result| result.outcome)
            .collect::<Vec<_>>(),
        receipts
            .into_iter()
            .map(|report| report.outcome.unwrap())
            .collect::<Vec<_>>(),
    );
    let retry = exchange(
        member,
        &origin,
        packet(vec![], vec![interaction.clone()], vec![], vec![]),
    )
    .await;
    assert!(retry.results.is_empty());
    assert!(exchange(member, &target, advertise()).await.take.is_empty());
    let outcome = SendOutcome::Sent { external_id: None };
    exchange(
        member,
        &target,
        packet(
            vec![],
            vec![],
            vec![Report {
                outcome: Some(outcome.clone()),
                ..accepted
            }],
            vec![],
        ),
    )
    .await;
    let lookup = vec![interaction.request_id().to_owned()];
    let recovered = exchange(
        member,
        &origin,
        packet(vec![], vec![], vec![], lookup.clone()),
    )
    .await;
    assert_eq!(recovered.results[0].outcome, outcome);
    let foreign = exchange(
        &other,
        &origin,
        Exchange {
            workspace_id: "other".into(),
            ..packet(vec![], vec![], vec![], lookup)
        },
    )
    .await;
    assert!(foreign.results.is_empty());

    let response = request(
        app,
        Method::GET,
        rules_path,
        json!(null),
        Some(&dir.owner()),
    )
    .await;
    assert_eq!(read(response).await, initial_rules);
    let response = request(
        app,
        Method::PUT,
        rules_path,
        json!({
            "workspace_id":"live","project_id":test_project(),"revision":initial_rules["revision"],
            "rules":{"mode":"restricted","grants":[]}
        }),
        Some(&dir.owner()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let workspace = member.host.runtime.saved_state().1.unwrap();
    assert_eq!(
        member.shared_workspace_rules(&workspace).grants(),
        Some(&[][..])
    );

    let mut before_rules = initial_rules.clone();
    before_rules["rules"]["grants"][0]["capabilities"] = json!(["chat.read", "chat.send"]);
    let current_rules = read(
        request(
            app,
            Method::GET,
            rules_path,
            json!(null),
            Some(&dir.owner()),
        )
        .await,
    )
    .await;
    before_rules["revision"] = current_rules["revision"].clone();
    let response = request(
        app,
        Method::PUT,
        rules_path,
        before_rules,
        Some(&dir.owner()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved_rules = read(response).await;
    let former_id = members[first_leader].1.server_id();
    let response = request(
        app,
        Method::PUT,
        assignment_path,
        json!({
            "workspace_id":"live","project_id":test_project(),
            "revision":changed["revision"],
            "executors":{"chat.send":replacement, "moderate-chat":former_id}
        }),
        Some(&dir.owner()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved_assignments = read(response).await;
    server_membership::refresh(&candidate).await;
    for (_, peer, _) in members {
        server_membership::refresh(peer).await;
    }
    let current: Vec<_> = members
        .iter()
        .map(|(_, node, _)| node.server_id())
        .collect();
    let mut added = current.clone();
    added.push(candidate.server_id());
    added.sort();
    let mut final_voters = added.clone();
    final_voters.retain(|id| id != &former_id);
    let voters_path = "/api/server-membership/workspaces/live/voters";
    assert_eq!(
        request(
            &other_app,
            Method::PUT,
            voters_path,
            json!({"expected_revision":1,"server_ids":added}),
            Some(&other_token)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    assert_eq!(
        request(
            app,
            Method::PUT,
            voters_path,
            json!({"expected_revision":1,"server_ids":[member.server_id(), other_target]}),
            Some(&dir.owner()),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let change = async |revision, voters: &[String]| {
        let response = request(
            app,
            Method::PUT,
            voters_path,
            json!({"expected_revision":revision-1,"server_ids":voters}),
            Some(&dir.owner()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(read(response).await["revision"], revision);
    };
    let match_view = async |dir: &Directory, app: &Router, revision, voters: &[String]| {
        let status = read(
            request(
                app,
                Method::GET,
                "/api/server-membership/connection",
                json!(null),
                Some(&dir.owner()),
            )
            .await,
        )
        .await;
        status["workspace_voters"]["live"]["revision"] == revision
            && status["workspace_voters"]["live"]["server_ids"] == json!(voters)
    };
    let wait_for_change = async |dir: &Directory, app: &Router, revision, voters: &[String]| {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if match_view(dir, app, revision, voters).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the workspace shows the final voting configuration committed in Raft");
    };
    change(2u64, &added).await;
    wait_for_change(&candidate_dir, &candidate_app, 2u64, &added).await;
    change(3u64, &final_voters).await;
    let (former_dir, former, former_app) = members[first_leader];
    let former_stop = CancellationToken::new();
    let former_task = tokio::spawn(workspace_quorum::sync(former.clone(), former_stop.clone()));
    for (peer_dir, peer_app) in members
        .iter()
        .map(|(dir, _, app)| (*dir, *app))
        .chain([(&candidate_dir, &candidate_app)])
    {
        wait_for_change(peer_dir, peer_app, 3u64, &final_voters).await;
        let token = peer_dir.owner();
        let response = request(peer_app, Method::GET, rules_path, json!(null), Some(&token)).await;
        assert_eq!(read(response).await, saved_rules);
        let response = request(
            peer_app,
            Method::GET,
            assignment_path,
            json!(null),
            Some(&token),
        )
        .await;
        assert_eq!(read(response).await, saved_assignments);
    }
    assert_eq!(
        request(
            former_app,
            Method::PUT,
            voters_path,
            json!({"expected_revision":3,"server_ids":added}),
            Some(&former_dir.owner())
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let transfer = "/api/server-membership/workspaces/live/leadership-transfer";
    let next_id = candidate.server_id();
    let transfer_request = json!({"expected_revision":3,"server_id":next_id});
    assert_eq!(
        request(app, Method::POST, transfer, transfer_request.clone(), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &other_app,
            Method::POST,
            transfer,
            transfer_request.clone(),
            Some(&other_token)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            app,
            Method::POST,
            transfer,
            json!({"expected_revision":3,"server_id":former_id}),
            Some(&dir.owner())
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            app,
            Method::POST,
            transfer,
            json!({"expected_revision":2,"server_id":next_id}),
            Some(&dir.owner())
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let response = request(
        app,
        Method::POST,
        transfer,
        transfer_request,
        Some(&dir.owner()),
    )
    .await;
    let status = response.status();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let after_transfer: Vec<_> = final_voters
        .iter()
        .filter(|id| *id != &member.server_id())
        .cloned()
        .collect();
    let demotion = json!({"expected_revision":3,"server_ids":after_transfer});
    assert_eq!(
        request(
            app,
            Method::PUT,
            voters_path,
            demotion.clone(),
            Some(&dir.owner())
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let candidate_token = candidate_dir.owner();
    let response = request(
        &candidate_app,
        Method::PUT,
        voters_path,
        demotion,
        Some(&candidate_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(read(response).await["revision"], 4);
    for (peer_dir, peer_app) in members
        .iter()
        .map(|(dir, _, app)| (*dir, *app))
        .chain([(&candidate_dir, &candidate_app)])
    {
        wait_for_change(peer_dir, peer_app, 4u64, &after_transfer).await;
        let token = peer_dir.owner();
        assert_eq!(
            read(request(peer_app, Method::GET, rules_path, json!(null), Some(&token)).await).await,
            saved_rules
        );
        assert_eq!(
            read(
                request(
                    peer_app,
                    Method::GET,
                    assignment_path,
                    json!(null),
                    Some(&token)
                )
                .await
            )
            .await,
            saved_assignments
        );
    }
    let status = read(
        request(
            &other_app,
            Method::GET,
            "/api/server-membership/connection",
            json!(null),
            Some(&other_token),
        )
        .await,
    )
    .await;
    assert_eq!(status["workspace_voters"]["other"]["revision"], 1);
    assert_eq!(
        status["workspace_voters"]["other"]["server_ids"],
        json!([other_target])
    );
    former_stop.cancel();
    former_task.await.unwrap();
    candidate_stop.cancel();
    candidate_task.await.unwrap();

    let response = request(
        &other_app,
        Method::GET,
        assignment_path,
        json!(null),
        Some(&other_token),
    )
    .await;
    assert_eq!(read(response).await, other_saved);
    let response = request(
        &other_app,
        Method::GET,
        rules_path,
        json!(null),
        Some(&other_token),
    )
    .await;
    assert_eq!(read(response).await["revision"], 0);
    for (stop, task) in tasks {
        stop.cancel();
        if let Some(task) = task {
            task.await.unwrap();
        }
    }
    other_stop.cancel();
    other_task.await.unwrap();
    anchor_task.abort();
}

#[tokio::test]
async fn workspace_recovers_when_transfer_target_disconnects_with_a_competing_request() {
    use super::super::{project_transfer, quorum_relay, workspace_quorum};
    use crate::quorum::replication::{ReplicationKind, ReplicationRequest};
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    let (anchor_dir, anchor, anchor_app) = node("directory");
    let voters = [node("live"), node("live"), node("live")];
    let blocked_target = Arc::new(std::sync::Mutex::new(None::<String>));
    let elected = Arc::new(Notify::new());
    let network = anchor_app.layer(axum::middleware::from_fn({
        let blocked_target = blocked_target.clone();
        let elected = elected.clone();
        move |request: Request, next: axum::middleware::Next| {
            let target = blocked_target.lock().unwrap().clone();
            let elected = elected.clone();
            async move {
                if let Some(target) = target
                    && request.uri().path() == quorum_relay::REPLICATION_PATH
                {
                    let (parts, body) = request.into_parts();
                    let bytes = to_bytes(body, 256 * 1024).await.unwrap();
                    if let Ok(ReplicationRequest::Submit(frame)) = serde_json::from_slice(&bytes)
                        && frame.header.sender_id == target
                        && frame.header.group.workspace_id.as_deref() == Some("live")
                        && matches!(
                            frame.header.kind,
                            ReplicationKind::AppendEntries | ReplicationKind::SnapshotChunk
                        )
                    {
                        // Only the elected successor sends these requests. Cut its
                        // replication before it can commit an entry in its new term.
                        elected.notify_one();
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return next
                        .run(Request::from_parts(parts, Body::from(bytes)))
                        .await;
                }
                next.run(request).await
            }
        }
    }));
    let (url, anchor_task) = serve(network).await;
    let owner = anchor
        .registry
        .authenticate(&anchor_dir.owner(), now())
        .unwrap();
    for (dir, member, _) in &voters {
        join(&anchor, &owner, &url, dir, member).await;
    }
    for (_, member, _) in &voters {
        server_membership::refresh(member).await;
    }
    anchor
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&url), now())
        .unwrap();
    anchor
        .registry
        .set_workspace_voters(
            &owner,
            "live",
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: voters.iter().map(|(_, node, _)| node.server_id()).collect(),
            },
            now(),
        )
        .unwrap();
    for (_, member, _) in &voters {
        server_membership::refresh(member).await;
    }
    let mut tasks: Vec<_> = voters
        .iter()
        .map(|(_, member, _)| {
            let stop = CancellationToken::new();
            let task = tokio::spawn(workspace_quorum::sync(member.clone(), stop.clone()));
            (stop, Some(task))
        })
        .collect();
    let rules_path = project_transfer::RULES;
    let assignment_path = project_transfer::ASSIGNMENTS;
    let initial_rules = json!({"workspace_id":"live","project_id":test_project(),"revision":0,"rules":{"mode":"local"}});
    let (leader, rules) = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            for (index, (dir, _, app)) in voters.iter().enumerate() {
                let response = request(
                    app,
                    Method::PUT,
                    rules_path,
                    initial_rules.clone(),
                    Some(&dir.owner()),
                )
                .await;
                if response.status() == StatusCode::OK {
                    return (index, read(response).await);
                }
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a majority elects the initial workspace leader");
    let target = (leader + 1) % voters.len();
    let other = (leader + 2) % voters.len();
    let (leader_dir, _, leader_app) = &voters[leader];
    let leader_token = leader_dir.owner();
    let target_id = voters[target].1.server_id();
    let other_id = voters[other].1.server_id();
    let response = request(
        leader_app,
        Method::PUT,
        assignment_path,
        json!({
            "workspace_id":"live","project_id":test_project(),"revision":0,"executors":{"send-chat": target_id}
        }),
        Some(&leader_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let assignments = read(response).await;

    // The test checks both survivors immediately after disconnecting the
    // successor. A majority commit alone need not include the third voter.
    for index in [target, other] {
        let (dir, _, app) = &voters[index];
        let token = dir.owner();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let response =
                    request(app, Method::GET, assignment_path, json!(null), Some(&token)).await;
                if response.status() == StatusCode::OK && read(response).await == assignments {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("both followers applied the assignment before the handoff");
    }

    let transfer = "/api/server-membership/workspaces/live/leadership-transfer";
    *blocked_target.lock().unwrap() = Some(target_id.clone());
    let handoff = {
        let app = leader_app.clone();
        let token = leader_token.clone();
        tokio::spawn(async move {
            request(
                &app,
                Method::POST,
                transfer,
                json!({"expected_revision":1,"server_id":target_id}),
                Some(&token),
            )
            .await
        })
    };
    tokio::time::timeout(Duration::from_secs(6), elected.notified())
        .await
        .expect("the successor wins the election and tries to replicate its first entry");
    let competing = tokio::time::timeout(
        Duration::from_secs(2),
        request(
            leader_app,
            Method::POST,
            transfer,
            json!({"expected_revision":1,"server_id":other_id}),
            Some(&leader_token),
        ),
    )
    .await
    .expect("a competing transfer does not wait behind the first one");
    assert_eq!(competing.status(), StatusCode::CONFLICT);
    assert_eq!(
        read(competing).await["error"]["message"],
        "A workspace leadership transfer is already in progress."
    );

    tasks[target].0.cancel();
    tasks[target].1.take().unwrap().await.unwrap();
    *blocked_target.lock().unwrap() = None;
    let response = handoff.await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        read(response).await["error"]["message"],
        "Workspace leadership transfer was not confirmed."
    );

    for index in [leader, other] {
        let (dir, _, app) = &voters[index];
        let token = dir.owner();
        assert_eq!(
            read(request(app, Method::GET, rules_path, json!(null), Some(&token)).await).await,
            rules
        );
        assert_eq!(
            read(request(app, Method::GET, assignment_path, json!(null), Some(&token)).await).await,
            assignments
        );
    }
    let (recovered, revision) = tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            for index in [leader, other] {
                let (dir, _, app) = &voters[index];
                let response = request(app, Method::PUT, rules_path, json!({
                    "workspace_id":"live","project_id":test_project(),"revision":rules["revision"],"rules":{"mode":"restricted","grants":[]}
                }), Some(&dir.owner())).await;
                if response.status() == StatusCode::OK {
                    return (index, read(response).await);
                }
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("the surviving majority restores authoritative workspace writes");
    assert_ne!(revision["revision"], rules["revision"]);

    let (dir, _, app) = &voters[recovered];
    let updated = request(app, Method::PUT, assignment_path, json!({
        "workspace_id":"live","project_id":test_project(),"revision":assignments["revision"],"executors":{"send-chat":other_id}
    }), Some(&dir.owner())).await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated = read(updated).await;
    assert_ne!(updated["revision"], assignments["revision"]);

    let stop = CancellationToken::new();
    let task = tokio::spawn(workspace_quorum::sync(
        voters[target].1.clone(),
        stop.clone(),
    ));
    tasks[target] = (stop, Some(task));
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mut converged = true;
            for (dir, _, app) in &voters {
                let token = dir.owner();
                let rule = request(app, Method::GET, rules_path, json!(null), Some(&token)).await;
                let assignment =
                    request(app, Method::GET, assignment_path, json!(null), Some(&token)).await;
                converged &= rule.status().is_success()
                    && read(rule).await == revision
                    && assignment.status().is_success()
                    && read(assignment).await == updated;
            }
            if converged {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the reconnected voter and the surviving majority agree on the latest state");

    for (stop, task) in tasks {
        stop.cancel();
        task.unwrap().await.unwrap();
    }
    anchor_task.abort();
}

#[tokio::test]
async fn workspace_automatically_replaces_a_voter_only_after_catch_up_and_current_majority() {
    use super::super::{project_transfer, quorum_relay, workspace_quorum};
    use crate::quorum::replication::{ReplicationKind, ReplicationRequest};
    use acheflow_media_api::server_membership::SetWorkspaceVoters;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio_util::sync::CancellationToken;

    let (dir, anchor, app) = node("directory");
    let voters = [node("live"), node("live"), node("live")];
    let (standby_dir, standby, standby_app) = node("live");
    let (unapproved_dir, unapproved, _) = node("live");
    let standby_id = standby.server_id();
    let isolated = Arc::new(AtomicBool::new(false));
    let blocked = Arc::new(AtomicBool::new(false));
    let network = app.layer(axum::middleware::from_fn({
        let isolated = isolated.clone();
        let blocked = blocked.clone();
        let standby_id = standby_id.clone();
        move |request: Request, next: axum::middleware::Next| {
            let standby_id = standby_id.clone();
            let isolated = isolated.clone();
            let blocked = blocked.clone();
            async move {
                if isolated.load(Ordering::Acquire)
                    && request.uri().path() == quorum_relay::REPLICATION_PATH
                {
                    let (parts, body) = request.into_parts();
                    let bytes = to_bytes(body, 256 * 1024).await.unwrap();
                    if let Ok(ReplicationRequest::Submit(frame)) = serde_json::from_slice(&bytes)
                        && frame.header.recipient_id == standby_id
                        && matches!(
                            frame.header.kind,
                            ReplicationKind::AppendEntries | ReplicationKind::SnapshotChunk
                        )
                    {
                        blocked.store(true, Ordering::Release);
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return next
                        .run(Request::from_parts(parts, Body::from(bytes)))
                        .await;
                }
                next.run(request).await
            }
        }
    }));
    let (url, anchor_task) = serve(network).await;
    let owner = anchor.registry.authenticate(&dir.owner(), now()).unwrap();
    let nodes = voters
        .iter()
        .map(|(dir, node, _)| (dir, node))
        .chain([(&standby_dir, &standby), (&unapproved_dir, &unapproved)])
        .collect::<Vec<_>>();
    for &(dir, member) in &nodes {
        join(&anchor, &owner, &url, dir, member).await;
    }
    for &(_, member) in &nodes {
        server_membership::refresh(member).await;
    }
    anchor
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&url), now())
        .unwrap();
    let bootstrap = anchor
        .registry
        .set_workspace_voters(
            &owner,
            "live",
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: voters.iter().map(|(_, node, _)| node.server_id()).collect(),
            },
            now(),
        )
        .unwrap();
    for &(_, member) in &nodes {
        server_membership::refresh(member).await;
    }
    let start = |member: Arc<Access>| {
        let stop = CancellationToken::new();
        let task = tokio::spawn(workspace_quorum::sync(member, stop.clone()));
        (stop, Some(task))
    };
    let mut tasks: Vec<_> = voters
        .iter()
        .map(|(_, node, _)| start(node.clone()))
        .collect();
    let standby_task = start(standby.clone());
    let unapproved_task = start(unapproved.clone());
    let rules_path = project_transfer::RULES;
    let assignments_path = project_transfer::ASSIGNMENTS;
    let policy_path = "/api/server-membership/workspaces/live/voter-replacement";
    let rules = json!({"workspace_id":"live","project_id":test_project(),"revision":0,"rules":{"mode":"local"}});
    let (leader, rules) = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            for (index, (dir, _, app)) in voters.iter().enumerate() {
                let response = request(
                    app,
                    Method::PUT,
                    rules_path,
                    rules.clone(),
                    Some(&dir.owner()),
                )
                .await;
                if response.status() == StatusCode::OK {
                    return (index, read(response).await);
                }
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a majority elects the initial workspace leader");
    let (leader_dir, leader_node, leader_app) = &voters[leader];
    let leader_token = leader_dir.owner();
    let returns = (leader + 1) % voters.len();
    let missing = (leader + 2) % voters.len();
    let missing_id = voters[missing].1.server_id();
    let response = request(
        leader_app,
        Method::PUT,
        assignments_path,
        json!({
            "workspace_id":"live","project_id":test_project(),"revision":0,"executors":{"send-chat":missing_id}
        }),
        Some(&leader_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let initial_assignments = read(response).await;

    server_membership::refresh(&standby).await;
    for (_, member, _) in &voters {
        server_membership::refresh(member).await;
    }
    let policy = json!({"revision":0,"offline_after_secs":10,"standby_ids":[standby_id]});
    assert_eq!(
        request(leader_app, Method::PUT, policy_path, policy.clone(), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = request(
        leader_app,
        Method::PUT,
        policy_path,
        policy,
        Some(&leader_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let authorized = read(response).await;
    let standby_token = standby_dir.owner();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let response = request(
                &standby_app,
                Method::GET,
                policy_path,
                json!(null),
                Some(&standby_token),
            )
            .await;
            if response.status() == StatusCode::OK && read(response).await == authorized {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the designated standby follows the log while the full electorate is available");

    for index in [returns, missing] {
        tasks[index].0.cancel();
        tasks[index].1.take().unwrap().await.unwrap();
    }
    // A synchronized standby cannot replace either voter when the old
    // electorate is down to one of three.
    tokio::time::sleep(Duration::from_secs(12)).await;
    let current = workspace_quorum::current_voters(leader_node).unwrap().1;
    assert_eq!(current, bootstrap);
    let current = workspace_quorum::current_voters(&standby).unwrap().1;
    assert_eq!(current, bootstrap);
    assert_eq!(request(leader_app, Method::PUT, rules_path, json!({
        "workspace_id":"live","project_id":test_project(),"revision":rules["revision"],"rules":{"mode":"restricted","grants":[]}
    }), Some(&leader_token)).await.status(), StatusCode::SERVICE_UNAVAILABLE);

    isolated.store(true, Ordering::Release);
    tasks[returns] = start(voters[returns].1.clone());
    let latest =
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                for index in [leader, returns] {
                    let (dir, _, app) = &voters[index];
                    let response = request(app, Method::PUT, assignments_path, json!({
                    "workspace_id":"live","project_id":test_project(),"revision":initial_assignments["revision"],
                    "executors":{"send-chat":missing_id,"moderate-chat":leader_node.server_id()}
                }), Some(&dir.owner())).await;
                    if response.status() == StatusCode::OK {
                        return read(response).await;
                    }
                    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("returning a current voter restores the old majority");

    // Keep the majority available for longer than the configured offline
    // interval. The authorized standby is behind, and the other server was
    // never approved, so neither can be promoted.
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(blocked.load(Ordering::Acquire));
    for index in [leader, returns] {
        assert_eq!(
            workspace_quorum::current_voters(&voters[index].1)
                .unwrap()
                .1,
            bootstrap
        );
    }
    assert_eq!(
        read(
            request(
                &standby_app,
                Method::GET,
                assignments_path,
                json!(null),
                Some(&standby_token)
            )
            .await
        )
        .await,
        initial_assignments
    );
    isolated.store(false, Ordering::Release);

    let mut expected = bootstrap.server_ids.clone();
    expected.retain(|id| id != &missing_id);
    expected.push(standby_id.clone());
    expected.sort();
    tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            if [&voters[leader].1, &voters[returns].1, &standby]
                .iter()
                .all(|node| {
                    workspace_quorum::current_voters(node).is_some_and(|(_, voters)| {
                        voters.revision == bootstrap.revision + 1 && voters.server_ids == expected
                    })
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("only the caught-up authorized standby replaces the missing voter");
    assert_eq!(
        read(
            request(
                &standby_app,
                Method::GET,
                assignments_path,
                json!(null),
                Some(&standby_token)
            )
            .await
        )
        .await,
        latest
    );
    assert_eq!(
        read(
            request(
                &standby_app,
                Method::GET,
                rules_path,
                json!(null),
                Some(&standby_token)
            )
            .await
        )
        .await,
        rules
    );
    let policy = read(
        request(
            &standby_app,
            Method::GET,
            policy_path,
            json!(null),
            Some(&standby_token),
        )
        .await,
    )
    .await;
    assert_eq!(policy["standby_ids"], json!([]));
    assert_ne!(policy["revision"], authorized["revision"]);
    assert!(!expected.contains(&unapproved.server_id()));

    for (stop, task) in tasks.into_iter().chain([standby_task, unapproved_task]) {
        stop.cancel();
        if let Some(task) = task {
            task.await.unwrap();
        }
    }
    anchor_task.abort();
}

const JOINT_CRASH_CATALOG: &str = "ACHEFLOW_JOINT_CRASH_CATALOG";
const JOINT_CRASH_ADDRESS: &str = "ACHEFLOW_JOINT_CRASH_ADDRESS";

#[tokio::test]
async fn directory_recovers_joint_configuration_after_leader_process_crash() {
    use super::super::{
        directory_quorum, registry::server_membership::directory_recovery::RecoveryPublication,
    };
    use crate::quorum::relay::VoteConfig;
    use acheflow_media_api::server_membership::SetDirectoryVoters;
    use openraft::type_config::alias::LogIdOf;
    use openraft::vote::RaftLeaderId;
    use std::collections::BTreeSet;
    use tokio_util::sync::CancellationToken;

    if let Some(path) = std::env::var_os(JOINT_CRASH_CATALOG) {
        let address = std::env::var(JOINT_CRASH_ADDRESS).unwrap().parse().unwrap();
        joint_crash_leader(std::path::Path::new(&path), address).await;
        return;
    }

    let (issuer_dir, issuer, issuer_app) = node("issuer");
    let (former_dir, former, former_app) = node("former-leader");
    let (next_dir, next, next_app) = node("successor");
    let (retired_dir, retired, _) = node("outgoing-voter");
    let (learner_dir, learner, _) = node("incoming-voter");
    let issuer_network = issuer_app.clone().layer(axum::middleware::from_fn(
        |request: Request, next: axum::middleware::Next| async move {
            let mut response = next.run(request).await;
            response.headers_mut().insert(
                axum::http::header::CONNECTION,
                axum::http::HeaderValue::from_static("close"),
            );
            response
        },
    ));
    let (issuer_url, issuer_http) = serve(issuer_network).await;
    let former_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let former_addr = former_listener.local_addr().unwrap();
    let former_url = format!("http://{former_addr}");
    let (next_url, next_http) = serve(next_app.clone()).await;
    let owner_token = issuer_dir.owner();
    let owner = issuer.registry.authenticate(&owner_token, now()).unwrap();
    let members = [
        (&former, &former_dir),
        (&next, &next_dir),
        (&retired, &retired_dir),
        (&learner, &learner_dir),
    ];
    for (member, dir) in members {
        join(&issuer, &owner, &issuer_url, dir, member).await;
    }
    for (member, _) in members {
        server_membership::refresh(member).await;
    }

    for (anchor, url) in [(&former, &former_url), (&next, &next_url)] {
        issuer
            .registry
            .set_server_anchor(&owner, &anchor.server_id(), Some(url), now())
            .unwrap();
    }
    let old: BTreeSet<_> = [former.server_id(), next.server_id(), retired.server_id()].into();
    let target: BTreeSet<_> = [former.server_id(), next.server_id(), learner.server_id()].into();
    let bootstrap = issuer
        .registry
        .set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision: 0,
                server_ids: old.iter().cloned().collect(),
            },
            now(),
        )
        .unwrap();
    assert!(
        issuer
            .registry
            .prepare_directory_quorum()
            .unwrap()
            .is_none()
    );
    issuer
        .registry
        .admit_directory_learner(&owner, &learner.server_id(), now())
        .unwrap();
    for (member, _) in members {
        server_membership::refresh(member).await;
    }

    let group = former.registry.prepare_directory_quorum().unwrap().unwrap();
    let former_id = former.server_id();
    let former_token = former_dir.owner();
    let survivors = [
        (&next, &next_dir),
        (&retired, &retired_dir),
        (&learner, &learner_dir),
    ];
    drop(former_app);
    drop(former);
    drop(former_listener);
    let (_, test_module) = module_path!().split_once("::").unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(format!(
            "{test_module}::directory_recovers_joint_configuration_after_leader_process_crash"
        ))
        .arg("--nocapture")
        .env(JOINT_CRASH_CATALOG, former_dir.path())
        .env(JOINT_CRASH_ADDRESS, former_addr.to_string())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let (next_raft, next_relay) = directory_quorum::open(next.clone(), group.clone())
        .await
        .unwrap();
    let (retired_raft, retired_relay) = directory_quorum::open(retired.clone(), group.clone())
        .await
        .unwrap();
    let (learner_raft, learner_relay) = directory_quorum::open(learner.clone(), group.clone())
        .await
        .unwrap();
    let surviving_rafts = [&next_raft, &retired_raft, &learner_raft];
    for raft in surviving_rafts {
        raft.runtime_config().elect(false);
    }
    let stop = CancellationToken::new();
    let verify = async {
        let wait = Some(Duration::from_secs(22));
        let next_token = next.registry.upstream().unwrap().token;
        let endpoint = format!(
            "{former_url}{}",
            server_membership::DIRECTORY_RECOVERY_CERTIFICATE_PATH
        );
        let wait_for_publication = async |sealed| {
            tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    if let Ok(response) = next
                        .membership_link
                        .client
                        .get(&endpoint)
                        .bearer_auth(&next_token)
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await
                        && response.status().is_success()
                    {
                        let publication = response.json::<RecoveryPublication>().await.unwrap();
                        if publication.checkpoint.roster.directory_writes_sealed == sealed {
                            break publication;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the first leader publishes the expected recovery certificate")
        };
        let unsealed = wait_for_publication(false).await;
        assert_eq!(
            request(
                &issuer_app,
                Method::PUT,
                server_membership::DIRECTORY_WRITE_SEAL_PATH,
                json!(unsealed),
                Some(&owner_token),
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        for (member, _) in survivors {
            server_membership::refresh(member).await;
        }
        let sealed = wait_for_publication(true).await;
        issuer_http.abort();
        let response = next
            .membership_link
            .client
            .put(format!(
                "{former_url}{}",
                server_membership::DIRECTORY_CHANGE_PATH
            ))
            .bearer_auth(&former_token)
            .header("x-acheflow-request", "1")
            .json(&json!({"expected_revision": bootstrap.revision, "server_ids": target}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);

        tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                for (member, _) in survivors {
                    server_membership::refresh(member).await;
                }
                if survivors.iter().all(|(member, dir)| {
                    let owner = member.registry.authenticate(&dir.owner(), now()).unwrap();
                    let roster = member.registry.server_roster(&owner, now()).unwrap();
                    roster.directory_voter_history.is_empty()
                        && roster.directory_voter_change.is_some()
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the surviving nodes learn the pending voter set");
        std::fs::write(former_dir.path().with_file_name("append-joint"), []).unwrap();
        let joint_path = former_dir.path().with_file_name("committed-joint");
        let joint_log: LogIdOf<VoteConfig> = tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                if let Ok(data) = std::fs::read(&joint_path)
                    && let Ok(log) = serde_json::from_slice(&data)
                {
                    break log;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the former leader commits the joint entry and waits");

        for raft in surviving_rafts {
            raft.wait(wait)
                .metrics(
                    |metrics| {
                        metrics.committed_membership_config.log_id().as_ref() == Some(&joint_log)
                    },
                    "the surviving peers commit joint membership before the crash",
                )
                .await
                .unwrap();
        }
        child.kill().await.unwrap();
        assert!(!child.wait().await.unwrap().success());

        next_raft.runtime_config().elect(true);
        next_raft
            .wait(wait)
            .current_leader(
                next.server_id(),
                "successor elected with the former leader offline",
            )
            .await
            .unwrap();
        let metrics = next_raft
            .wait(wait)
            .metrics(
                |metrics| {
                    metrics
                        .committed_membership_config
                        .get_joint_config()
                        .as_slice()
                        == [target.clone()]
                },
                "successor commits final membership with the former leader still offline",
            )
            .await
            .unwrap();
        let final_log = metrics
            .committed_membership_config
            .log_id()
            .clone()
            .unwrap();
        assert!(final_log.index() > joint_log.index());
        assert_eq!(final_log.committed_leader_id().node_id(), &next.server_id());
        assert!(final_log.committed_leader_id().term() > sealed.readiness.term);
        for raft in surviving_rafts {
            raft.wait(wait)
                .metrics(
                    |metrics| {
                        metrics.committed_membership_config.log_id().as_ref() == Some(&final_log)
                    },
                    "every survivor commits the successor's final membership",
                )
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(16), async {
            loop {
                if let Some(publication) = next.directory_recovery.publication()
                    && publication.readiness.term == final_log.committed_leader_id().term()
                {
                    assert!(
                        publication
                            .certificate
                            .verifies(&publication.checkpoint, &publication.readiness)
                    );
                    assert!(
                        publication
                            .certificate
                            .receipts
                            .iter()
                            .all(|receipt| receipt.voter != former_id)
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the new voters certify the successor while the former leader is offline");

        let (reopened, restarted_app) = open(&former_dir, "former-leader");
        assert_eq!(reopened.server_id(), former_id);
        let owner = reopened
            .registry
            .authenticate(&former_token, now())
            .unwrap();
        let recovered = reopened.registry.server_roster(&owner, now()).unwrap();
        assert!(recovered.directory_voter_history.is_empty());
        assert!(recovered.directory_voter_change.is_some());
        let (restarted_raft, restarted_relay) =
            directory_quorum::open(reopened.clone(), group.clone())
                .await
                .unwrap();
        restarted_raft
            .wait(wait)
            .metrics(
                |metrics| metrics.committed_membership_config.log_id().as_ref() == Some(&joint_log),
                "the former leader restores the durable joint entry before resuming transport",
            )
            .await
            .unwrap();
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind(former_addr).unwrap();
        let listener = socket.listen(16).unwrap();
        let restarted_http =
            tokio::spawn(async move { axum::serve(listener, restarted_app).await.unwrap() });
        let converge = async {
            restarted_raft
                .wait(wait)
                .metrics(
                    |metrics| {
                        metrics.committed_membership_config.log_id().as_ref() == Some(&final_log)
                            && metrics.current_leader.as_ref() == Some(&next.server_id())
                    },
                    "the restarted former leader catches up from its joint configuration",
                )
                .await
                .unwrap();
            let members = [
                (&reopened, &former_dir),
                (&next, &next_dir),
                (&retired, &retired_dir),
                (&learner, &learner_dir),
            ];
            tokio::time::timeout(Duration::from_secs(18), async {
                loop {
                    for (member, _) in members {
                        server_membership::refresh(member).await;
                    }
                    if members.iter().all(|(member, dir)| {
                        let owner = member.registry.authenticate(&dir.owner(), now()).unwrap();
                        let roster = member.registry.server_roster(&owner, now()).unwrap();
                        roster.directory_voter_change.is_none()
                            && roster.directory_voter_history.len() == 1
                            && roster.directory_voter_history.last().is_some_and(|commit| {
                                commit.log_index == final_log.index()
                                    && commit.voters.revision == bootstrap.revision + 1
                                    && commit.voters.server_ids.iter().eq(target.iter())
                            })
                            && member.registry.upstream().unwrap().recovery_route()
                                == Some((next.server_id().as_str(), next_url.as_str()))
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect(
                "every peer, including the restarted leader, sees the successor's final directory",
            );
            stop.cancel();
            Ok::<_, std::io::Error>(())
        };
        tokio::try_join!(
            converge,
            directory_quorum::serve(&reopened, &group, &restarted_raft, &restarted_relay, &stop),
        )
        .unwrap();
        restarted_raft.shutdown().await.unwrap();
        restarted_http.abort();
        Ok::<(), std::io::Error>(())
    };
    tokio::try_join!(
        verify,
        directory_quorum::serve(&next, &group, &next_raft, &next_relay, &stop),
        directory_quorum::serve(&retired, &group, &retired_raft, &retired_relay, &stop),
        directory_quorum::serve(&learner, &group, &learner_raft, &learner_relay, &stop),
    )
    .unwrap();
    for raft in surviving_rafts {
        raft.shutdown().await.unwrap();
    }
    next_http.abort();
}

async fn joint_crash_leader(path: &std::path::Path, address: std::net::SocketAddr) {
    use super::super::directory_quorum;
    use openraft::async_runtime::watch::WatchReceiver;
    use openraft::membership::RaftMembership;
    use openraft::vote::RaftLeaderId;
    use openraft::{EntryPayload, Membership, Precondition};
    use std::collections::{BTreeMap, BTreeSet};
    use tokio_util::sync::CancellationToken;

    let (access, app) = open_catalog(path, "former-leader");
    let group = access.registry.prepare_directory_quorum().unwrap().unwrap();
    let (raft, relay) = directory_quorum::open(access.clone(), group.clone())
        .await
        .unwrap();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(address).unwrap();
    let listener = socket.listen(16).unwrap();
    let stop = CancellationToken::new();
    let park_after_joint = async {
        let wait = Some(Duration::from_secs(18));
        raft.wait(wait)
            .current_leader(access.server_id(), "initial leader")
            .await
            .unwrap();
        raft.wait(wait)
            .metrics(
                |metrics| {
                    metrics
                        .last_applied
                        .as_ref()
                        .is_some_and(|log| log.committed_leader_id().term() == metrics.current_term)
                },
                "the first leader commits an entry in its own term",
            )
            .await
            .unwrap();
        let roster = access.registry.quorum_routing(&group).unwrap().0;
        let learner_id = roster.directory_learners.keys().next().unwrap().clone();
        let learner_node = group.active_learner(&roster, &learner_id).unwrap();
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                match raft
                    .add_learner(learner_id.clone(), learner_node.clone(), true)
                    .await
                {
                    Ok(_) => break,
                    Err(openraft::error::RaftError::APIError(
                        openraft::error::ClientWriteError::ForwardToLeader(_),
                    )) => tokio::time::sleep(Duration::from_millis(100)).await,
                    Err(error) => panic!("admitting the learner failed: {error}"),
                }
            }
        })
        .await
        .expect("the first leader admits and catches up the learner");

        let target = loop {
            server_membership::refresh(&access).await;
            if path.with_file_name("append-joint").exists()
                && let Some(view) = access
                    .directory_recovery
                    .publication()
                    .and_then(|publication| publication.managed_roles)
                && view.roles.pending_authorized()
            {
                break view
                    .roles
                    .network_voter_change
                    .unwrap()
                    .server_ids
                    .into_iter()
                    .collect::<BTreeSet<_>>();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let roster = access.registry.quorum_routing(&group).unwrap().0;
        let old: BTreeSet<_> = group
            .committed(&roster)
            .unwrap()
            .server_ids
            .iter()
            .cloned()
            .collect();
        let observed = raft
            .metrics()
            .borrow_watched()
            .committed_membership_config
            .clone();
        let nodes: BTreeMap<_, _> = observed
            .membership()
            .nodes()
            .map(|(id, node)| (id.clone(), node.clone()))
            .collect();
        let uniform = Membership::new(vec![target.clone()], nodes.clone()).unwrap();
        assert!(
            !observed
                .membership()
                .supports_direct_transition_to(&uniform)
        );
        let joint = Membership::new(vec![old.clone(), target.clone()], nodes).unwrap();
        let joint_log = raft
            .append_membership(
                joint,
                EntryPayload::Blank,
                [Precondition::LastMembershipLogId {
                    last_membership_log_id: observed.log_id().clone(),
                }],
            )
            .await
            .unwrap()
            .log_id;

        std::fs::write(
            path.with_file_name("committed-joint"),
            serde_json::to_vec(&joint_log).unwrap(),
        )
        .unwrap();
        std::future::pending::<std::io::Result<()>>().await
    };
    tokio::try_join!(
        park_after_joint,
        directory_quorum::serve_with_reconciliation(
            &access,
            &group,
            &raft,
            &relay,
            &stop,
            std::future::pending()
        ),
        async { axum::serve(listener, app).await },
    )
    .unwrap();
}

#[tokio::test]
async fn directory_voters_can_change_twice_through_joint_consensus() {
    use super::super::{directory_quorum, quorum_relay};
    use crate::quorum::{
        GroupIdentity, LogStore,
        relay::{VoteConfig, Voter},
        replication::{Header, ReplicationKind, ReplicationPeer},
    };
    use acheflow_media_api::server_membership::SetDirectoryVoters;
    use openraft::RaftLogReader;
    use openraft::entry::RaftEntry;
    use openraft::type_config::alias::VoteOf;
    use tokio_util::sync::CancellationToken;

    let (coord_dir, coordinator, coord_app) = node("live");
    let (anchor_dir, anchor, anchor_app) = node("anchor");
    let (peer_dir, learner, _) = node("moderation");
    let (coord_url, coord_task) = serve(coord_app.clone()).await;
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let token = coord_dir.owner();
    let owner = coordinator.registry.authenticate(&token, now()).unwrap();
    join(&coordinator, &owner, &coord_url, &anchor_dir, &anchor).await;
    join(&coordinator, &owner, &coord_url, &peer_dir, &learner).await;
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    coordinator
        .registry
        .set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision: 0,
                server_ids: vec![coordinator.server_id()],
            },
            now(),
        )
        .unwrap();
    let group = coordinator
        .registry
        .prepare_directory_quorum()
        .unwrap()
        .unwrap();
    server_membership::refresh(&learner).await;
    assert!(
        learner
            .registry
            .prepare_directory_quorum()
            .unwrap()
            .is_none()
    );
    let path = format!(
        "{}{}",
        server_membership::DIRECTORY_LEARNERS_PATH,
        learner.server_id()
    );
    assert_eq!(
        request(&coord_app, Method::PUT, &path, json!(null), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
    );
    assert_eq!(
        request(&coord_app, Method::PUT, &path, json!(null), Some(&token))
            .await
            .status(),
        StatusCode::NO_CONTENT,
    );
    server_membership::refresh(&anchor).await;
    coordinator
        .registry
        .admit_directory_learner(&owner, &anchor.server_id(), now())
        .unwrap();
    server_membership::refresh(&anchor).await;
    server_membership::refresh(&learner).await;
    assert_eq!(
        learner.registry.prepare_directory_quorum().unwrap(),
        Some(group.clone())
    );
    assert_eq!(
        learner.quorum_view(&group).unwrap().2.server_ids,
        [coordinator.server_id()]
    );

    let (raft, relay) = directory_quorum::open(coordinator.clone(), group.clone())
        .await
        .unwrap();
    let (follower, follower_relay) = directory_quorum::open(learner.clone(), group.clone())
        .await
        .unwrap();
    let (lagging, lagging_relay) = directory_quorum::open(anchor.clone(), group.clone())
        .await
        .unwrap();
    let start_lagging = tokio::sync::Notify::new();
    let stop = CancellationToken::new();
    let replication = async {
        raft.wait(Some(Duration::from_secs(12)))
            .current_leader(coordinator.server_id(), "initial voter")
            .await
            .unwrap();
        let learner_id = learner.server_id();
        let committed = raft
            .wait(Some(Duration::from_secs(8)))
            .metrics(
                |metrics| metrics.membership_config.get_node(&learner_id).is_some(),
                "admitted learner enters the committed membership",
            )
            .await
            .unwrap();
        assert_eq!(
            committed.membership_config.voter_ids().collect::<Vec<_>>(),
            [coordinator.server_id()]
        );
        let index = tokio::time::timeout(
            Duration::from_secs(8),
            raft.client_write("directory event".into()),
        )
        .await
        .unwrap()
        .unwrap()
        .log_id
        .index();
        follower
            .wait(Some(Duration::from_secs(8)))
            .applied_index_at_least(Some(index), "learner catches up through the anchor")
            .await
            .unwrap();

        let forged = crate::quorum::relay::Packet {
            group: group.clone(),
            id: "77".repeat(16),
            sender_id: learner_id.clone(),
            recipient_id: coordinator.server_id(),
            expires_at_ms: now() + 5000,
            election: crate::quorum::relay::Election::Vote {
                request: openraft::raft::VoteRequest::<VoteConfig>::new(
                    VoteOf::<VoteConfig>::new(50, learner_id.clone()),
                    None,
                ),
            },
        };
        let credential = learner.quorum_view(&group).unwrap().1.quorum_keys[&learner_id];
        let proof = learner
            .sign_quorum(&credential, &forged.signing_bytes().unwrap())
            .unwrap();
        let message = crate::quorum::relay::RelayRequest::Submit(crate::quorum::relay::Signed {
            body: forged,
            proof,
        });
        assert_eq!(
            request(
                &anchor.protect(anchor.routes()),
                Method::POST,
                quorum_relay::PATH,
                serde_json::to_value(message).unwrap(),
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN,
        );
        assert!(
            learner
                .seal_frame(
                    Header {
                        group: group.clone(),
                        id: "88".repeat(16),
                        sender_id: learner_id.clone(),
                        recipient_id: coordinator.server_id(),
                        kind: ReplicationKind::AppendEntries,
                        expires_at_ms: now() + 5000,
                    },
                    b"learner cannot write"
                )
                .is_err()
        );
        let change = json!({"expected_revision":group.voters_revision,"server_ids":[learner_id]});
        assert_eq!(
            request(
                &coord_app,
                Method::PUT,
                server_membership::DIRECTORY_CHANGE_PATH,
                change.clone(),
                None
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED,
        );
        assert_eq!(
            request(
                &coord_app,
                Method::PUT,
                server_membership::DIRECTORY_CHANGE_PATH,
                change,
                Some(&token)
            )
            .await
            .status(),
            StatusCode::ACCEPTED,
        );
        server_membership::refresh(&anchor).await;
        server_membership::refresh(&learner).await;
        let final_members = follower
            .wait(Some(Duration::from_secs(14)))
            .metrics(
                |metrics| {
                    metrics
                        .committed_membership_config
                        .voter_ids()
                        .collect::<Vec<_>>()
                        == [learner_id.clone()]
                },
                "new configuration commits on the promoted learner",
            )
            .await
            .unwrap();
        assert_eq!(
            final_members
                .committed_membership_config
                .get_joint_config()
                .len(),
            1
        );
        follower
            .wait(Some(Duration::from_secs(14)))
            .current_leader(learner_id.clone(), "promoted voter becomes leader")
            .await
            .unwrap();
        let new_index = tokio::time::timeout(
            Duration::from_secs(8),
            follower.client_write("after reconfiguration".into()),
        )
        .await
        .unwrap()
        .unwrap()
        .log_id
        .index();
        raft.wait(Some(Duration::from_secs(8)))
            .current_leader(learner_id, "retired voter follows the new leader")
            .await
            .unwrap();
        let wait_for_publication = async |expected| {
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let roster = coordinator.quorum_view(&group).unwrap().1;
                    if roster.directory_voter_history.len() == expected {
                        assert!(roster.directory_voter_change.is_none());
                        return roster.directory_voter_history;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("committed membership is published by the directory")
        };
        let first = wait_for_publication(1).await;
        assert_eq!(first[0].voters.server_ids, [learner.server_id()]);
        server_membership::refresh(&anchor).await;
        server_membership::refresh(&learner).await;
        start_lagging.notify_one();
        lagging
            .wait(Some(Duration::from_secs(10)))
            .applied_index_at_least(
                Some(new_index),
                "lagging learner catches up from promoted leader",
            )
            .await
            .unwrap();
        assert_eq!(
            request(
                &coord_app,
                Method::PUT,
                server_membership::DIRECTORY_CHANGE_PATH,
                json!({"expected_revision":first[0].voters.revision,"server_ids":[coordinator.server_id()]}),
                Some(&token),
            )
            .await
            .status(),
            StatusCode::ACCEPTED,
        );
        server_membership::refresh(&anchor).await;
        server_membership::refresh(&learner).await;
        raft.wait(Some(Duration::from_secs(18)))
            .current_leader(
                coordinator.server_id(),
                "retired voter returns and becomes leader",
            )
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(8),
            raft.client_write("after second reconfiguration".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let history = wait_for_publication(2).await;
        assert!(history.starts_with(&first));
        assert_eq!(history[1].voters.server_ids, [coordinator.server_id()]);
        assert!(history[1].log_index > history[0].log_index);
        stop.cancel();
    };
    let lagging_server = async {
        start_lagging.notified().await;
        directory_quorum::serve(&anchor, &group, &lagging, &lagging_relay, &stop).await
    };
    let (_, voter_result, learner_result, lagging_result) = tokio::join!(
        replication,
        directory_quorum::serve(&coordinator, &group, &raft, &relay, &stop),
        directory_quorum::serve(&learner, &group, &follower, &follower_relay, &stop),
        lagging_server,
    );
    voter_result.unwrap();
    learner_result.unwrap();
    lagging_result.unwrap();
    lagging.shutdown().await.unwrap();
    raft.shutdown().await.unwrap();
    follower.shutdown().await.unwrap();
    drop(follower);
    let identity = GroupIdentity {
        network_id: group.network_id.clone(),
        workspace_id: None,
        server_id: learner.server_id(),
    };
    let path = learner
        .directory_quorum_root
        .join(format!("{}.redb", identity.network_id));
    let mut store = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match LogStore::<VoteConfig>::open(&path, &identity) {
                Err(error)
                    if matches!(
                        error.get_ref().and_then(|error| error.downcast_ref()),
                        Some(redb::DatabaseError::DatabaseAlreadyOpen)
                    ) =>
                {
                    // Raft's replication workers can still hold readers after shutdown.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .expect("replication workers released the directory store")
    .unwrap();
    let entries = store.try_get_log_entries(..).await.unwrap();
    let joint: Vec<_> = entries
        .iter()
        .filter_map(|entry| entry.get_membership())
        .filter(|membership| membership.get_joint_config().as_slice().len() == 2)
        .map(|membership| membership.get_joint_config().as_slice().to_vec())
        .collect();
    let first = BTreeSet::from([coordinator.server_id()]);
    let second = BTreeSet::from([learner.server_id()]);
    assert_eq!(
        joint,
        [vec![first.clone(), second.clone()], vec![second, first]]
    );
    coord_task.abort();
    anchor_task.abort();
}

async fn check_directory_elections(partition: bool) {
    use super::super::directory_quorum::{self, DirectoryRaft};
    use super::super::quorum_relay::{PATH as ELECTION_PATH, REPLICATION_PATH};
    use acheflow_media_api::server_membership::{SetDirectoryVoters, SetWorkspaceVoters};
    use openraft::async_runtime::watch::WatchReceiver;
    use openraft::{Instant, ServerState};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    type Node = (
        DirectoryRaft,
        CancellationToken,
        JoinHandle<std::io::Result<()>>,
    );
    let (coord_dir, coordinator, coord_app) = node("coordinator");
    let (anchor_dir, anchor, anchor_app) = node("anchor");
    let voters = [node("live"), node("moderation"), node("relay")];
    let (coord_url, coord_task) = serve(coord_app).await;
    let isolated_voter = Arc::new(std::sync::RwLock::new(None::<String>));
    let blocked = Arc::new(AtomicUsize::new(0));
    let anchor_app = anchor_app.layer(axum::middleware::from_fn({
        let isolated_voter = isolated_voter.clone();
        let blocked = blocked.clone();
        move |request: Request, next: axum::middleware::Next| {
            let isolated = isolated_voter.read().unwrap().clone();
            let blocked = blocked.clone();
            async move {
                if let Some(isolated) = isolated
                    && matches!(request.uri().path(), ELECTION_PATH | REPLICATION_PATH)
                {
                    let (parts, body) = request.into_parts();
                    let bytes = axum::body::to_bytes(body, 256 * 1024).await.unwrap();
                    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
                    let message = &envelope["message"];
                    let route = message.get("header").unwrap_or(&message["body"]);
                    assert!(route["recipient_id"].is_string());
                    // Cut both directions at the anchor while all Raft processes keep running.
                    if route["sender_id"] == isolated || route["recipient_id"] == isolated {
                        blocked.fetch_add(1, Ordering::Relaxed);
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return next
                        .run(Request::from_parts(parts, Body::from(bytes)))
                        .await;
                }
                next.run(request).await
            }
        }
    }));
    let (anchor_url, anchor_task) = serve(anchor_app).await;
    let owner = coordinator
        .registry
        .authenticate(&coord_dir.owner(), now())
        .unwrap();
    join(&coordinator, &owner, &coord_url, &anchor_dir, &anchor).await;
    server_membership::refresh(&anchor).await;
    for (dir, access, _) in &voters {
        join(&coordinator, &owner, &coord_url, dir, access).await;
        server_membership::refresh(access).await;
    }
    coordinator
        .registry
        .set_server_anchor(&owner, &anchor.server_id(), Some(&anchor_url), now())
        .unwrap();
    let config = coordinator
        .registry
        .set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision: 0,
                server_ids: voters
                    .iter()
                    .map(|(_, access, _)| access.server_id())
                    .collect(),
            },
            now(),
        )
        .unwrap();
    let shutdown = CancellationToken::new();
    let coordinator_quorum =
        tokio::spawn(coordinator.clone().sync_directory_quorum(shutdown.clone()));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !coordinator
            .registry
            .server_roster(&owner, now())
            .unwrap()
            .directory_quorum_active
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let alternate = SetDirectoryVoters {
        expected_revision: config.revision,
        server_ids: vec![voters[0].1.server_id()],
    };
    assert_eq!(
        coordinator
            .registry
            .set_directory_voters(&owner, alternate, now())
            .unwrap_err()
            .status(),
        409
    );
    server_membership::refresh(&anchor).await;
    for (_, access, _) in &voters {
        server_membership::refresh(access).await;
    }
    let expected_roster = coordinator.registry.server_roster(&owner, now()).unwrap();

    shutdown.cancel();
    coordinator_quorum.await.unwrap();
    let start = async |index: usize| {
        let access = voters[index].1.clone();
        let group = access.registry.prepare_directory_quorum().unwrap().unwrap();
        assert_eq!(group.voters_revision, config.revision);
        let (raft, relay) = directory_quorum::open(access.clone(), group.clone())
            .await
            .unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn({
            let raft = raft.clone();
            let stop = stop.clone();
            async move { directory_quorum::serve(&access, &group, &raft, &relay, &stop).await }
        });
        (raft, stop, task)
    };
    let mut group_nodes = Vec::new();
    for index in 0..voters.len() {
        group_nodes.push(Some(start(index).await));
    }
    let wait_for_leader = async |nodes: &[Option<Node>], isolated: Option<usize>, stage: &str| {
        tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                for (index, node) in nodes.iter().enumerate() {
                    if Some(index) != isolated
                        && let Some((raft, _, _)) = node
                    {
                        let metrics = raft.metrics();
                        let metrics = metrics.borrow_watched();
                        if metrics.state == ServerState::Leader
                            && metrics
                                .last_quorum_acked
                                .as_ref()
                                .is_some_and(|ack| ack.elapsed() < Duration::from_millis(1500))
                        {
                            return index;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let states: Vec<_> = nodes
                .iter()
                .flatten()
                .map(|(raft, _, task)| {
                    let metrics = raft.metrics();
                    let metrics = metrics.borrow_watched();
                    (
                        metrics.state,
                        metrics.current_term,
                        metrics.last_log_index,
                        task.is_finished(),
                    )
                })
                .collect();
            panic!(
                "No leader confirmed by a majority: {stage}, states={states:?}, blocked={}",
                blocked.load(Ordering::Relaxed)
            )
        })
    };
    let stop_node = async |node: Node| {
        let (raft, stop, task) = node;
        stop.cancel();
        task.await.unwrap().unwrap();
        raft.shutdown().await.unwrap();
    };
    let write = async |node: &Node, value: &str| {
        tokio::time::timeout(
            Duration::from_secs(8),
            node.0.client_write(value.to_owned()),
        )
        .await
        .unwrap_or_else(|_| panic!("Write timed out: {value}"))
        .unwrap_or_else(|error| panic!("Write failed for {value}: {error}"))
        .log_id
        .index()
    };

    let original = wait_for_leader(&group_nodes, None, "initial election").await;
    let read_checkpoint = async |raft: &DirectoryRaft| {
        raft.with_state_machine(|machine| Box::pin(machine.applied()))
            .await
            .unwrap()
            .checkpoint()
            .cloned()
    };
    let original_raft = &group_nodes[original].as_ref().unwrap().0;
    let initial_checkpoint = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(checkpoint) = read_checkpoint(original_raft).await {
                break checkpoint;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("elected leader writes the directory checkpoint");
    assert_eq!(initial_checkpoint.roster, expected_roster);
    assert!(
        initial_checkpoint
            .roster
            .directory_credentials_digest
            .is_some()
    );
    let workspace = "failover-workspace";
    let workspace_voters = coordinator
        .registry
        .set_workspace_voters(
            &owner,
            workspace,
            Some(workspace),
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![coordinator.server_id()],
            },
            now(),
        )
        .unwrap();
    // Refresh only the leader. Its peers must get the change from the log.
    server_membership::refresh(&voters[original].1).await;
    let checkpoint = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(checkpoint) = read_checkpoint(original_raft).await
                && checkpoint.workspace_voters.get(workspace) == Some(&workspace_voters)
            {
                break checkpoint;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("workspace voter changes are committed at the same roster revision");
    assert_eq!(checkpoint.roster, initial_checkpoint.roster);
    coord_task.abort();
    let _ = coord_task.await;
    let before_loss = write(
        group_nodes[original].as_ref().unwrap(),
        "before leader loss",
    )
    .await;
    if partition {
        *isolated_voter.write().unwrap() = Some(voters[original].1.server_id());
        let minority = &group_nodes[original].as_ref().unwrap().0;
        let minority_write = tokio::time::timeout(
            Duration::from_secs(3),
            minority.client_write("isolated leader".into()),
        );
        let majority_write = async {
            let replacement = wait_for_leader(&group_nodes, Some(original), "live partition").await;
            assert_ne!(replacement, original);
            write(
                group_nodes[replacement].as_ref().unwrap(),
                "majority during partition",
            )
            .await
        };
        let (minority_write, majority_at) = tokio::join!(minority_write, majority_write);
        assert!(!matches!(minority_write, Ok(Ok(_))));
        assert!(majority_at > before_loss);
        assert!(blocked.load(Ordering::Relaxed) > 0);
        assert_eq!(
            minority
                .with_raft_state(|state| state.local_committed().map(|log| log.index()))
                .await
                .unwrap(),
            Some(before_loss),
        );
        *isolated_voter.write().unwrap() = None;
        minority
            .wait(Some(Duration::from_secs(10)))
            .applied_index_at_least(Some(majority_at), "isolated voter catches up after healing")
            .await
            .unwrap();
    } else {
        stop_node(group_nodes[original].take().unwrap()).await;
        let replacement = wait_for_leader(&group_nodes, None, "leader stopped").await;
        assert_ne!(replacement, original);
        let promoted_at = write(
            group_nodes[replacement].as_ref().unwrap(),
            "after leader loss",
        )
        .await;

        assert_eq!(
            read_checkpoint(&group_nodes[replacement].as_ref().unwrap().0).await,
            Some(checkpoint.clone()),
            "replacement leader recovers the committed registry with its issuer offline",
        );
        let follower = (0..voters.len())
            .find(|&index| index != replacement && index != original)
            .unwrap();
        stop_node(group_nodes[follower].take().unwrap()).await;
        let survivor = &group_nodes[replacement].as_ref().unwrap().0;
        let isolated = tokio::time::timeout(
            Duration::from_secs(3),
            survivor.client_write("without majority".into()),
        )
        .await;
        assert!(!matches!(isolated, Ok(Ok(_))));
        assert_eq!(
            survivor
                .with_raft_state(|state| state.local_committed().map(|log| log.index()))
                .await
                .unwrap(),
            Some(promoted_at),
        );

        group_nodes[original] = Some(start(original).await);
        let leader = wait_for_leader(&group_nodes, None, "quorum restored").await;
        let restored_at = write(group_nodes[leader].as_ref().unwrap(), "majority restored").await;
        group_nodes[follower] = Some(start(follower).await);
        for (raft, _, _) in group_nodes.iter().flatten() {
            raft.wait(Some(Duration::from_secs(10)))
                .applied_index_at_least(Some(restored_at), "restarted voter catches up")
                .await
                .unwrap();
            assert_eq!(read_checkpoint(raft).await.as_ref(), Some(&checkpoint));
        }
    }
    for (raft, stop, task) in group_nodes.into_iter().flatten() {
        stop.cancel();
        task.await.unwrap().unwrap();
        raft.shutdown().await.unwrap();
    }
    anchor_task.abort();
}

async fn check_relayed_raft_replication(workspace: Option<&str>) {
    use crate::quorum::{
        GroupIdentity, LogStore, ReplicatedState,
        relay::{ElectionRelay, QuorumGroup, QuorumNode, RelayNetworkFactory, VoteConfig, Voter},
    };
    use acheflow_media_api::server_membership::{SetDirectoryVoters, SetWorkspaceVoters};
    use openraft::entry::RaftEntry;
    use openraft::network::{NetAppend, NetSnapshot, NetVote, RPCOption};
    use openraft::raft::{AppendEntriesRequest, AppendError, VoteRequest};
    use openraft::storage::{
        RaftLogStorage, RaftLogStorageExt, RaftSnapshotBuilder, RaftStateMachine,
    };
    use openraft::testing::log_id;
    use openraft::type_config::alias::{EntryOf, SnapshotOf, VoteOf};
    use openraft::{Config, EntryPayload, Raft, RaftLogReader};
    use std::{future::pending, io::Cursor};
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
    struct ApplicationState(Vec<String>);

    impl ReplicatedState<VoteConfig> for ApplicationState {
        fn apply(&mut self, entry: &EntryOf<VoteConfig>) {
            if let EntryPayload::Normal(value) = &entry.payload {
                self.0.push(value.clone());
            }
        }
    }

    let (coord_dir, coordinator, coord_app) = node("directory");
    let (anchor_dir, anchor, anchor_app) = node("anchor-workspace");
    let (sender_dir, sender, _) = node(workspace.unwrap_or("sender-workspace"));
    let (receiver_dir, receiver, _) = node(workspace.unwrap_or("receiver-workspace"));
    if workspace.is_none() {
        *receiver.host.runtime.workspace.write().unwrap() = None;
    }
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
    let voters = if let Some(workspace) = workspace {
        coordinator.registry.set_workspace_voters(
            &owner,
            workspace,
            None,
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: member_ids.clone(),
            },
            now(),
        )
    } else {
        coordinator.registry.set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision: 0,
                server_ids: member_ids.clone(),
            },
            now(),
        )
    }
    .unwrap();
    for member in [&anchor, &sender, &receiver] {
        server_membership::refresh(member).await;
    }
    coord_task.abort();
    let _ = coord_task.await;
    let group = QuorumGroup {
        network_id: coordinator.server_id(),
        workspace_id: workspace.map(str::to_owned),
        voters_revision: voters.revision,
    };
    let serving_sender = ElectionRelay::new(sender.clone(), group.clone()).unwrap();
    let serving_receiver = ElectionRelay::new(receiver.clone(), group.clone()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let (_, roster, _) = sender.quorum_view(&group).unwrap();
    let start = async |server: String,
                       configured: Vec<String>,
                       workspace: Option<&str>,
                       wrong_agreement: Option<bool>| {
        let identity = GroupIdentity {
            network_id: group.network_id.clone(),
            workspace_id: workspace.map(str::to_owned),
            server_id: server.clone(),
        };
        let path = directory.path().join(format!(
            "{server}-{workspace:?}-{}-{wrong_agreement:?}.redb",
            configured.len()
        ));
        let mut store = LogStore::<VoteConfig>::create(&path, &identity).unwrap();
        let nodes: BTreeMap<_, _> = configured
            .into_iter()
            .map(|id| {
                let mut node = QuorumNode::from_roster(&roster, &id).unwrap();
                if id == sender.server_id() {
                    match wrong_agreement {
                        Some(false) => node.signing_key[0] ^= 1,
                        Some(true) => node.agreement_key[0] ^= 1,
                        None => {}
                    }
                }
                (id, node)
            })
            .collect();
        let initial = EntryOf::<VoteConfig>::new_membership(
            log_id::<VoteConfig>(0, sender.server_id(), 0),
            openraft::Membership::from(nodes),
        );
        let log_id = initial.log_id();
        store.blocking_append([initial]).await.unwrap();
        store.save_committed(Some(log_id.clone())).await.unwrap();
        let machine = store
            .state_machine(ApplicationState::default())
            .await
            .unwrap();
        let config = Arc::new(Config {
            enable_elect: false,
            ..Config::default()
        });
        let relay = if server == sender.server_id() {
            serving_sender.clone()
        } else {
            serving_receiver.clone()
        };
        let raft = Raft::new(server, config, RelayNetworkFactory(relay), store, machine)
            .await
            .unwrap();
        (raft, identity, path, log_id)
    };
    let stop = CancellationToken::new();
    let wrong_scope = if workspace.is_some() {
        None
    } else {
        Some("other-workspace")
    };
    let (wrong_raft, _, _, _) =
        start(receiver.server_id(), member_ids.clone(), wrong_scope, None).await;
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
    let (wrong_voters, _, _, _) = start(
        receiver.server_id(),
        vec![receiver.server_id()],
        workspace,
        None,
    )
    .await;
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
    for wrong_agreement in [false, true] {
        let (wrong_keys, _, _, _) = start(
            receiver.server_id(),
            member_ids.clone(),
            workspace,
            Some(wrong_agreement),
        )
        .await;
        assert_eq!(
            tokio::time::timeout(
                Duration::from_secs(2),
                serving_receiver.run(&wrong_keys, &stop)
            )
            .await
            .unwrap()
            .unwrap_err()
            .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        wrong_keys.shutdown().await.unwrap();
    }
    let (raft_sender, _, _, _) =
        start(sender.server_id(), member_ids.clone(), workspace, None).await;
    let (raft_receiver, identity, path, log_id) =
        start(receiver.server_id(), member_ids, workspace, None).await;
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
            Some(log_id.clone()),
        );
        assert!(
            !NetVote::vote(&mut network, old_vote, deadline)
                .await
                .unwrap()
                .vote_granted
        );
        let committed = VoteOf::<VoteConfig>::new_committed(7, sender.server_id());
        let index_one = openraft::testing::log_id::<VoteConfig>(7, sender.server_id(), 1);
        let index_two = openraft::testing::log_id::<VoteConfig>(7, sender.server_id(), 2);
        let value = "replicated-value".repeat(9000);
        let entry = EntryOf::<VoteConfig>::new_normal(index_one.clone(), value.clone());
        let append = AppendEntriesRequest::<VoteConfig> {
            vote: committed.clone(),
            prev_log_id: Some(log_id.clone()),
            entries: vec![entry.clone()],
            leader_commit: Some(index_one.clone()),
        };
        let deadline = RPCOption::new(Duration::from_secs(8));
        let mut wrong_sender = serving_receiver.link(sender.server_id());
        assert!(
            NetAppend::append_entries(&mut wrong_sender, append.clone(), deadline.clone())
                .await
                .is_err()
        );
        assert_eq!(
            NetAppend::append_entries(&mut network, append, deadline.clone())
                .await
                .unwrap(),
            Ok(Some(index_one.clone()))
        );
        raft_receiver
            .wait(Some(Duration::from_secs(4)))
            .applied_index(Some(1), "relayed append")
            .await
            .unwrap();
        let stale = AppendEntriesRequest::<VoteConfig> {
            vote: VoteOf::<VoteConfig>::new_committed(6, sender.server_id()),
            prev_log_id: Some(log_id.clone()),
            entries: Vec::new(),
            leader_commit: None,
        };
        assert_eq!(
            NetAppend::append_entries(&mut network, stale, deadline.clone())
                .await
                .unwrap(),
            Err(AppendError::HigherVote(committed.clone()))
        );
        let conflict = AppendEntriesRequest::<VoteConfig> {
            vote: committed.clone(),
            prev_log_id: Some(index_two.clone()),
            entries: Vec::new(),
            leader_commit: None,
        };
        assert!(matches!(
            NetAppend::append_entries(&mut network, conflict, deadline.clone()).await.unwrap(),
            Err(AppendError::Conflict { log_id, .. }) if log_id == index_two
        ));

        let snapshot_store = LogStore::<VoteConfig>::create(
            &directory.path().join("snapshot-source.redb"),
            &GroupIdentity {
                server_id: sender.server_id(),
                ..identity.clone()
            },
        )
        .unwrap();
        let mut machine = snapshot_store
            .state_machine(ApplicationState::default())
            .await
            .unwrap();
        let nodes: BTreeMap<_, _> = [sender.server_id(), receiver.server_id()]
            .into_iter()
            .map(|id| {
                let node = QuorumNode::from_roster(&roster, &id).unwrap();
                (id, node)
            })
            .collect();
        let entries = [
            EntryOf::<VoteConfig>::new_membership(log_id, openraft::Membership::from(nodes)),
            entry,
            EntryOf::<VoteConfig>::new_normal(index_two.clone(), "snapshot-tail".into()),
        ];
        machine
            .apply(futures_util::stream::iter(
                entries.map(|entry| Ok((entry, None))),
            ))
            .await
            .unwrap();
        let snapshot = machine
            .get_snapshot_builder()
            .await
            .build_snapshot()
            .await
            .unwrap();
        assert!(
            snapshot.snapshot.get_ref().len() > crate::quorum::replication::MAX_REPLICATION_BYTES
        );
        let mut foreign: Value = serde_json::from_slice(snapshot.snapshot.get_ref()).unwrap();
        foreign["workspace_id"] = json!("foreign-workspace");
        let foreign = SnapshotOf::<VoteConfig, _> {
            meta: snapshot.meta.clone(),
            snapshot: Cursor::new(serde_json::to_vec(&foreign).unwrap()),
        };
        assert!(
            NetSnapshot::<VoteConfig>::full_snapshot(
                &mut network,
                committed.clone(),
                foreign,
                pending(),
                deadline.clone()
            )
            .await
            .is_err()
        );
        raft_receiver
            .wait(Some(Duration::from_secs(2)))
            .applied_index(Some(1), "foreign snapshot rejected")
            .await
            .unwrap();

        let reply = NetSnapshot::<VoteConfig>::full_snapshot(
            &mut network,
            committed.clone(),
            snapshot,
            pending(),
            deadline,
        )
        .await
        .unwrap();
        assert_eq!(reply.vote, committed);
        raft_receiver
            .wait(Some(Duration::from_secs(4)))
            .applied_index(Some(2), "snapshot installed")
            .await
            .unwrap();
        stop.cancel();
        (committed, value)
    };
    let ((ballot, value), left, right) = tokio::join!(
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
    let machine = store
        .state_machine(ApplicationState::default())
        .await
        .unwrap();
    assert_eq!(machine.applied().await.0, [value, "snapshot-tail".into()]);
    anchor_task.abort();
}

#[tokio::test]
async fn replication_frames_require_the_pinned_recipient_and_workspace_after_restart() {
    use crate::quorum::{
        relay::{Client, MESSAGE_TTL_MS, Poll, QuorumGroup, Signed},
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
    let group = QuorumGroup {
        network_id: coordinator.server_id(),
        workspace_id: Some(WORKSPACE.into()),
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
    foreign_group.workspace_id = Some("foreign-workspace".into());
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
