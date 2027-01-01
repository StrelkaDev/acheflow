use super::tests::Directory;
use super::*;
use acheflow_media_api::{
    access::{PairResponse, Session},
    control::{ControlAction, ControlSnapshot},
    live::LiveStatus,
};
use axum::{
    body::{Body, to_bytes},
    http::Request as HttpRequest,
    routing::put,
};
use tower::ServiceExt;

fn fixture() -> (Directory, Arc<Access>, Router, String) {
    let directory = Directory::new();
    let (host, _) = crate::control::tests::host();
    let access = Access::open(directory.path(), host).unwrap();
    let owner = directory.owner();
    let snapshot = || async {
        let mut snapshot = ControlSnapshot {
            server_providers: vec![acheflow_media_api::server_provider::ServerProviderStatus {
                provider: "fixture".into(),
                server_owned: true,
                account_id: Some("private-account-fixture".into()),
                ..Default::default()
            }],
            client_executors: vec![acheflow_extension_api::client_execution::ExecutorStatus {
                client_id: "server-fixture".into(),
                generation: 1,
                expires_at_ms: u64::MAX,
                connections: vec![acheflow_extension_api::client_execution::Connection {
                    channel_label: None,
                    player_url: None,
                    stream_id: None,
                    id: "binding".into(),
                    provider: "fixture".into(),
                    account_id: "private-account-fixture".into(),
                    channel_id: "channel".into(),
                    capabilities: Default::default(),
                }],
            }],
            ..Default::default()
        };
        snapshot.extension_settings.insert(
            "fixture".into(),
            acheflow_media_api::workspace::ExtensionSettings {
                enabled: true,
                dependencies: Default::default(),
                config: std::collections::BTreeMap::from([(
                    "private-config".into(),
                    "fixture-value".into(),
                )]),
            },
        );
        snapshot
            .chat
            .entries
            .push(acheflow_extension_api::interaction::ChatEntry {
                cursor: 1,
                deleted: false,
                merged_into: None,
                delivery: vec![],
                message: acheflow_extension_api::interaction::ChatMessage {
                    platform: "fixture".into(),
                    channel_id: "channel".into(),
                    message_id: "message".into(),
                    user_id: "user".into(),
                    display_name: "Fixture".into(),
                    text: "private-chat-fixture".into(),
                    roles: vec![],
                    occurred_at_ms: 0,
                },
            });
        Json(snapshot)
    };
    let app = Router::new()
        .merge(access.routes())
        .merge(crate::relay::routes(access.host.runtime.clone()))
        .merge(crate::audio_monitor::routes().with_state(access.host.runtime.clone()))
        .merge(crate::server_workspace::routes(access.host.clone()))
        .route(
            "/api/live/status",
            get(|| async { Json(LiveStatus::default()) }),
        )
        .route(
            "/api/live/telemetry",
            get(crate::live::telemetry).with_state(access.host.runtime.clone()),
        )
        .route("/api/control/state", get(snapshot))
        .route("/api/control/commands", post(snapshot))
        .route(
            "/api/live/config",
            put(|| async { Json(LiveStatus::default()) }),
        )
        .route(
            "/api/live/outputs",
            post(crate::live::manage_outputs).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/mixer",
            post(crate::live::edit_mixer).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/take",
            post(crate::live::take_scene).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/source-preview",
            post(crate::live::renew_source_preview).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/sources",
            post(crate::live::save_source).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/output/profile",
            post(crate::live::save_output_profile).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/format/settings",
            post(crate::live::save_format_settings).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/format/start",
            post(crate::live::start_saved).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/format/stop",
            post(crate::live::stop_format).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/live/scenes",
            post(crate::live::save_scene).with_state(access.host.runtime.clone()),
        )
        .route(
            "/api/control/executor",
            post(crate::client_bridge::studio).with_state(access.host.clone()),
        )
        .route("/api/server/settings", get(|| async { "private-settings" }))
        .route(
            "/api/server/settings/egress",
            get(|| async { Json(4_000u32) }),
        )
        .route("/api/server/logs", get(|| async { "private-log" }));
    (directory, access.clone(), access.protect(app), owner)
}
async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: serde_json::Value,
    origin: Option<&str>,
) -> Response {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header(
            server_membership::VERSION_HEADER,
            server_membership::VERSION,
        )
        .header("host", "studio.example")
        .header("content-type", "application/json")
        .header("x-acheflow-request", "1")
        .header("x-acheflow-client", "native");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    app.clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}
async fn value(response: Response) -> serde_json::Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[test]
fn coordinator_addresses_require_https_except_for_literal_loopback() {
    let normalize = super::server_membership::coordinator_url;
    for (input, expected) in [
        (
            "https://coordinator.example/studio/",
            "https://coordinator.example/studio",
        ),
        ("http://127.0.0.1:8080/", "http://127.0.0.1:8080"),
        ("http://[::1]:8080", "http://[::1]:8080"),
    ] {
        assert_eq!(normalize(input).unwrap(), expected);
    }
    for input in [
        "http://coordinator.example",
        "https://name:secret@coordinator.example",
        "https://coordinator.example?x=1",
        "https://coordinator.example:0",
        "https://coordinator.example/#fragment",
        "file:///tmp/server",
    ] {
        assert!(normalize(input).is_err());
    }
}

#[tokio::test]
async fn authenticated_peers_exchange_and_replace_message_capabilities_without_roster_changes() {
    use acheflow_media_api::{
        peer_messages::MessageSupport,
        server_membership::{PeerSnapshot, ServerJoinResponse},
    };
    use serde_json::json;

    let (_directory, access, app, owner) = fixture();
    let mut peers = Vec::new();
    for (id, name) in [("11".repeat(16), "Live"), ("22".repeat(16), "Relay")] {
        let invite = value(
            call(
                &app,
                "POST",
                "/api/server-membership/invitations",
                Some(&owner),
                json!({"role":"live"}),
                None,
            )
            .await,
        )
        .await;
        let response = call(
            &app,
            "POST",
            "/api/server-membership/join",
            None,
            json!({"code":invite["code"],"server_id":id,"name":name}),
            None,
        )
        .await;
        let reply: ServerJoinResponse = serde_json::from_value(value(response).await).unwrap();
        peers.push((id, reply.token));
    }
    let [(first_id, first_token), (second_id, second_token)] = peers.try_into().unwrap();
    let path = server_membership::DISCOVERY_PATH;
    let announce = |token, body| call(&app, "POST", path, Some(token), body, None);
    let support = json!({"versions":[2,1,1],"topics":["chat.message","chat.message"]});
    assert_eq!(
        announce(&owner, support.clone()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        announce(
            &first_token,
            json!({"server_id":second_id,"versions":[1],"topics":[]})
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        announce(&first_token, json!({"versions":[0],"topics":[]}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let first: PeerSnapshot =
        serde_json::from_value(value(announce(&first_token, support).await).await).unwrap();
    assert_eq!(first.message_support.len(), 2);
    assert_eq!(first.message_support[0].server_id, access.server_id());
    assert_eq!(first.message_support[1].server_id, first_id);
    assert_eq!(
        first.message_support[1].support,
        MessageSupport {
            versions: vec![1, 2],
            topics: vec!["chat.message".into()]
        }
    );
    let second_support = json!({"versions":[1],"topics":["project.interaction"]});
    let second: PeerSnapshot =
        serde_json::from_value(value(announce(&second_token, second_support.clone()).await).await)
            .unwrap();
    assert_eq!(second.roster, first.roster);
    assert_eq!(second.message_support.len(), 3);
    assert!(
        second
            .message_support
            .iter()
            .any(|entry| entry.server_id == second_id)
    );

    assert_eq!(
        announce(
            &first_token,
            json!({"versions":[3],"topics":["chat.clear"]})
        )
        .await
        .status(),
        StatusCode::UPGRADE_REQUIRED
    );
    announce(
        &first_token,
        json!({"versions":[3,1],"topics":["chat.clear"]}),
    )
    .await;
    let changed: PeerSnapshot =
        serde_json::from_value(value(announce(&second_token, second_support.clone()).await).await)
            .unwrap();
    assert_eq!(changed.roster, first.roster);
    let changed_support = &changed
        .message_support
        .iter()
        .find(|entry| entry.server_id == first_id)
        .unwrap()
        .support;
    assert_eq!(
        changed_support,
        &MessageSupport {
            versions: vec![1, 3],
            topics: vec!["chat.clear".into()]
        }
    );

    let removed = format!("/api/server-membership/members/{first_id}");
    assert_eq!(
        call(&app, "DELETE", &removed, Some(&owner), json!(null), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let revoked = announce(&first_token, second_support.clone()).await;
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(revoked.headers()["x-acheflow-peer-revoked"], "1");
    let remaining: PeerSnapshot =
        serde_json::from_value(value(announce(&second_token, second_support).await).await).unwrap();
    assert!(
        !remaining
            .message_support
            .iter()
            .any(|entry| entry.server_id == first_id)
    );
}

#[tokio::test]
async fn workspace_voters_are_isolated_and_keep_their_majority_across_switch_and_restart() {
    use acheflow_media_api::server_membership::{
        PeerSnapshot, ServerConnection, ServerJoinRequest, ServerRole,
    };
    use serde_json::json;

    let (directory, access, app, owner) = fixture();
    let local_id = access.server_id();
    let local_workspace = access.host.runtime.saved_project().summary.unwrap().id;
    let other_workspace = "another-workspace";
    let admin = access.registry.authenticate(&owner, now()).unwrap();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let mut peers = Vec::new();
    for (id, name) in [("11".repeat(16), "Live"), ("22".repeat(16), "Moderation")] {
        let invitation = access
            .registry
            .invite_server(&admin, ServerRole::Live, now())
            .unwrap();
        let reply = access
            .registry
            .join_server(
                ServerJoinRequest {
                    code: invitation.code,
                    server_id: id.clone(),
                    name: name.into(),
                },
                None,
                now(),
            )
            .unwrap();
        peers.push((id, reply.token));
    }

    let announce = |token: &str, workspace: &str| {
        app.clone().oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri(server_membership::DISCOVERY_PATH)
                .header(
                    server_membership::VERSION_HEADER,
                    server_membership::VERSION,
                )
                .header("host", "studio.example")
                .header("content-type", "application/json")
                .header("x-acheflow-request", "1")
                .header("authorization", format!("Bearer {token}"))
                .header("x-acheflow-active-workspace", workspace)
                .body(Body::from(
                    json!({"versions":[1],"topics":["team.chat"]}).to_string(),
                ))
                .unwrap(),
        )
    };
    let [(live_id, live_token), (moderation_id, moderation_token)] = peers.try_into().unwrap();
    assert_eq!(
        announce(&live_token, &local_workspace)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = announce(&moderation_token, other_workspace).await.unwrap();
    let original: PeerSnapshot = serde_json::from_value(value(response).await).unwrap();

    let local_path = format!("/api/server-membership/workspaces/{local_workspace}/voters");
    let other_path = format!("/api/server-membership/workspaces/{other_workspace}/voters");
    let local = json!({"expected_revision":0,"server_ids":[local_id,live_id]});
    let save = |path, token, body| call(&app, "PUT", path, token, body, None);
    assert_eq!(
        save(&local_path, viewer.token.as_deref(), local.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        save(
            &local_path,
            Some(&owner),
            json!({"expected_revision":0,"server_ids":[moderation_id]})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let response = save(&local_path, Some(&owner), local.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = value(response).await;
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        value(save(&local_path, Some(&owner), local).await).await,
        saved
    );
    assert_eq!(
        save(
            &local_path,
            Some(&owner),
            json!({"expected_revision":0,"server_ids":[local_id]})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    assert_eq!(
        save(
            &other_path,
            Some(&owner),
            json!({"expected_revision":0,"server_ids":[moderation_id]})
        )
        .await
        .status(),
        StatusCode::OK
    );
    let switched = announce(&live_token, other_workspace).await.unwrap();
    let switched: PeerSnapshot = serde_json::from_value(value(switched).await).unwrap();
    assert_eq!(switched.roster, original.roster);
    assert_eq!(switched.workspace_voters[&local_workspace].majority(), 2);
    assert_eq!(switched.workspace_voters[other_workspace].majority(), 1);
    assert_eq!(
        switched.workspace_voters[&local_workspace].server_ids.len(),
        2
    );

    let updated = save(
        &other_path,
        Some(&owner),
        json!({"expected_revision":1,"server_ids":[moderation_id,live_id]}),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    assert_eq!(value(updated).await["revision"], 2);
    let local_anchor = format!("/api/server-membership/anchors/{local_id}");
    let peer_anchor = format!("/api/server-membership/anchors/{live_id}");
    assert_eq!(
        save(
            &local_anchor,
            viewer.token.as_deref(),
            json!({"state":"enabled","url":"https://anchor.invalid"})
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        save(
            &local_anchor,
            Some(&owner),
            json!({"state":"enabled","url":"http://anchor.invalid"})
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    for (path, url) in [
        (&local_anchor, "https://anchor-one.invalid"),
        (&peer_anchor, "https://anchor-two.invalid/acheflow"),
    ] {
        assert_eq!(
            save(path, Some(&owner), json!({"state":"enabled","url":url}))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let snapshot: PeerSnapshot = serde_json::from_value(
        value(announce(&moderation_token, other_workspace).await.unwrap()).await,
    )
    .unwrap();
    assert_eq!(snapshot.roster.anchors.len(), 2);
    assert_eq!(
        snapshot.roster.anchors[&local_id],
        "https://anchor-one.invalid"
    );
    assert_eq!(
        snapshot.roster.anchors[&live_id],
        "https://anchor-two.invalid/acheflow"
    );

    access
        .registry
        .revoke_server(&admin, &live_id, now())
        .unwrap();

    drop(app);
    drop(access);
    let (host, _) = crate::control::tests::host();
    let restarted = Access::open(directory.path(), host).unwrap();
    let response = call(
        &restarted.protect(restarted.routes()),
        "GET",
        "/api/server-membership/connection",
        Some(&owner),
        json!(null),
        None,
    )
    .await;
    let state: ServerConnection = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(state.workspace_voters[&local_workspace].majority(), 2);
    assert_eq!(state.workspace_voters[other_workspace].majority(), 2);
    assert_eq!(state.workspace_voters[other_workspace].revision, 2);
    let roster = state.roster.as_ref().unwrap();
    assert_eq!(roster.anchors.len(), 1);
    assert_eq!(roster.anchors[&local_id], "https://anchor-one.invalid");
    assert!(
        !state
            .roster
            .unwrap()
            .members
            .iter()
            .any(|member| member.id == live_id)
    );
}

#[tokio::test]
async fn moderation_workspaces_are_live_discoveries_and_do_not_grant_remote_access() {
    use acheflow_media_api::{
        peer_messages::{ActiveWorkspace, MessageSupport},
        project_events::ModerationWorkspace,
        server_membership::{ServerJoinRequest, ServerRole},
    };
    use serde_json::json;
    let (_directory, access, app, owner) = fixture();
    let admin = access.registry.authenticate(&owner, now()).unwrap();
    let viewer = paired(&app, &owner, &[P::ChatRead]).await;
    let moderator = paired(&app, &owner, &[P::ChatRead, P::ChatDelete]).await;
    let list = |token| {
        call(
            &app,
            "GET",
            "/api/moderation/workspaces",
            token,
            json!(null),
            None,
        )
    };
    assert_eq!(
        list(viewer.token.as_deref()).await.status(),
        StatusCode::FORBIDDEN
    );
    let mut peers = Vec::new();
    for (id, name) in [("11".repeat(16), "first"), ("22".repeat(16), "second")] {
        let invite = access
            .registry
            .invite_server(&admin, ServerRole::Live, now())
            .unwrap();
        let reply = access
            .registry
            .join_server(
                ServerJoinRequest {
                    code: invite.code,
                    server_id: id,
                    name: name.into(),
                },
                None,
                now(),
            )
            .unwrap();
        peers.push(reply.token);
    }
    let announce = |token: &str, workspace| {
        access
            .registry
            .announce_message_support(
                token,
                MessageSupport {
                    versions: vec![1],
                    topics: vec![],
                },
                Some(workspace),
                None,
                None,
                0,
            )
            .unwrap();
    };
    announce(&peers[0], ActiveWorkspace::Active { id: "alpha".into() });
    announce(&peers[1], ActiveWorkspace::Active { id: "beta".into() });
    let targets: Vec<ModerationWorkspace> =
        serde_json::from_value(value(list(moderator.token.as_deref()).await).await).unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].workspace_id, "alpha");
    assert_eq!(targets[1].workspace_id, "beta");
    assert_eq!(targets[1].server_id, "22".repeat(16));
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/project-chat-history?workspace_id=alpha",
            moderator.token.as_deref(),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    announce(&peers[0], ActiveWorkspace::Inactive);
    assert_eq!(
        value(list(moderator.token.as_deref()).await).await,
        json!([targets[1]])
    );
    let path = format!("/api/server-membership/members/{}", targets[1].server_id);
    assert_eq!(
        call(&app, "DELETE", &path, Some(&owner), json!(null), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        value(list(moderator.token.as_deref()).await).await,
        json!([])
    );
}

#[tokio::test]
async fn peer_message_receiver_routes_supported_topics_and_ignores_unknown_ones() {
    use acheflow_extension_api::interaction::ChatMessage;
    use acheflow_media_api::{
        peer_messages::{
            ActiveWorkspace, CHAT_MESSAGE, INTERACTION, PROTOCOL_VERSION, PeerBatch, PeerMessage,
            PeerReceipt, PeerSubscription, PeerSubscriptionPage,
        },
        project_events::{EventInput, EventPage, InteractionOutcome, ProjectEvent},
        server_membership::{
            ChatCollectorRequest, ServerJoinResponse, SharedChatEvent, SharedChatItem,
            SharedChatPage,
        },
    };
    use serde_json::json;

    let (_directory, access, app, owner) = fixture();
    let workspace_id = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .id
        .clone();
    let invite = value(
        call(
            &app,
            "POST",
            "/api/server-membership/invitations",
            Some(&owner),
            json!({"role":"live"}),
            None,
        )
        .await,
    )
    .await;
    let response = call(
        &app,
        "POST",
        "/api/server-membership/join",
        None,
        json!({"code":invite["code"],"server_id":"12".repeat(16),"name":"Member"}),
        None,
    )
    .await;
    let peer: ServerJoinResponse = serde_json::from_value(value(response).await).unwrap();
    let mut assignment = ChatCollectorRequest {
        provider: "fixture".into(),
        channel_id: "channel".into(),
        worker_id: format!("server-{}", "cc".repeat(16)),
        generation: None,
    };
    let lease = access
        .registry
        .claim_chat_collector(Some(&peer.token), assignment.clone())
        .unwrap();
    assignment.generation = Some(lease.generation);
    let item = SharedChatItem {
        id: "message-report".into(),
        occurred_at_ms: Some(111),
        event: SharedChatEvent::Message {
            message: ChatMessage {
                platform: "fixture".into(),
                channel_id: "channel".into(),
                message_id: "message".into(),
                user_id: "viewer".into(),
                display_name: "Viewer".into(),
                text: "Hello".into(),
                roles: vec![],
                occurred_at_ms: 111,
            },
        },
    };
    let project_id = access.host.runtime.saved_state().1.unwrap().project_id;
    let event = EventInput {
        project_id: Some(project_id.clone()),
        source: "fixture".into(),
        occurred_at_ms: 222,
        event: ProjectEvent::Interaction {
            event_id: "intent".into(),
            interaction_id: "fixture:wave".into(),
            outcome: InteractionOutcome::Completed,
        },
    };
    let mut actions = access.host.events.subscribe();
    let batch = PeerBatch {
        version: PROTOCOL_VERSION,
        workspace_id: workspace_id.clone(),
        messages: vec![
            PeerMessage::chat(&assignment, &item).unwrap(),
            PeerMessage {
                id: "future-message".into(),
                topic: "command.run".into(),
                occurred_at_ms: 333,
                payload: json!({"action":"arbitrary"}),
            },
            PeerMessage::project("interaction-report".into(), &event).unwrap(),
        ],
    };
    let body = serde_json::to_value(batch).unwrap();
    let path = peer_messages::PATH;
    let announce = |workspace: &str| {
        app.clone().oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri(server_membership::DISCOVERY_PATH)
                .header(
                    server_membership::VERSION_HEADER,
                    server_membership::VERSION,
                )
                .header("host", "studio.example")
                .header("content-type", "application/json")
                .header("x-acheflow-request", "1")
                .header("authorization", format!("Bearer {}", peer.token))
                .header("x-acheflow-active-workspace", workspace)
                .body(Body::from(
                    json!({"versions":[1],"topics":["chat.message"]}).to_string(),
                ))
                .unwrap(),
        )
    };
    for (id, expected) in [
        (
            "other-workspace",
            ActiveWorkspace::Active {
                id: "other-workspace".into(),
            },
        ),
        ("", ActiveWorkspace::Inactive),
    ] {
        let response = announce(id).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot: acheflow_media_api::server_membership::PeerSnapshot =
            serde_json::from_value(value(response).await).unwrap();
        assert_eq!(snapshot.roster, peer.roster);
        assert_eq!(snapshot.message_support[1].workspace, Some(expected));
        assert_eq!(
            call(&app, "POST", path, Some(&peer.token), body.clone(), None)
                .await
                .status(),
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        announce(&workspace_id).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "POST", path, Some(&owner), body.clone(), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mut version = body.clone();
    version["version"] = json!(PROTOCOL_VERSION + 1);
    assert_eq!(
        call(&app, "POST", path, Some(&peer.token), version, None)
            .await
            .status(),
        StatusCode::UPGRADE_REQUIRED
    );
    let mut mismatched = body.clone();
    mismatched["messages"][2]["topic"] = json!("project.donation");
    assert_eq!(
        call(&app, "POST", path, Some(&peer.token), mismatched, None)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    for _ in 0..2 {
        let response = call(&app, "POST", path, Some(&peer.token), body.clone(), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_value::<PeerReceipt>(value(response).await).unwrap(),
            PeerReceipt {
                accepted: 2,
                unsupported: 1,
                rejected: 0
            }
        );
    }

    let mut stale = body;
    stale["messages"][0]["payload"]["assignment"]["generation"] = json!("ab".repeat(16));
    let response = call(&app, "POST", path, Some(&peer.token), stale, None).await;
    assert_eq!(
        serde_json::from_value::<PeerReceipt>(value(response).await).unwrap(),
        PeerReceipt {
            accepted: 1,
            unsupported: 1,
            rejected: 1
        }
    );
    assert!(actions.try_recv().is_err());
    let response = call(
        &app,
        "GET",
        &format!("/api/project-events?workspace_id={workspace_id}&project_id={project_id}"),
        Some(&owner),
        json!(null),
        None,
    )
    .await;
    let events: EventPage = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(events.records.len(), 1);
    assert_eq!(events.records[0].input.occurred_at_ms, 222);
    assert!(events.records[0].received_at_ms.unwrap() > 222);
    let response = call(
        &app,
        "GET",
        &format!("/api/server-membership/chat-feed?workspace_id={workspace_id}&after=0"),
        Some(&peer.token),
        json!(null),
        None,
    )
    .await;
    let chat: SharedChatPage = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(chat.records.len(), 1);
    assert_eq!(chat.records[0].occurred_at_ms, Some(111));

    let subscription_path = peer_subscriptions::PATH;
    let mut subscription = PeerSubscription {
        project_id: Some(project_id.clone()),
        version: PROTOCOL_VERSION,
        workspace_id: workspace_id.clone(),
        topics: vec![
            INTERACTION.into(),
            CHAT_MESSAGE.into(),
            "future.report".into(),
        ],
        cursor: None,
    };
    assert_eq!(
        call(
            &app,
            "POST",
            subscription_path,
            Some(&owner),
            serde_json::to_value(&subscription).unwrap(),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = call(
        &app,
        "POST",
        subscription_path,
        Some(&peer.token),
        serde_json::to_value(&subscription).unwrap(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let first: PeerSubscriptionPage = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(first.unsupported, ["future.report"]);
    assert_eq!(
        first
            .deliveries
            .iter()
            .map(|delivery| delivery.message.topic.as_str())
            .collect::<Vec<_>>(),
        [CHAT_MESSAGE, INTERACTION]
    );
    assert_eq!(first.cursor.chat.after, 1);
    assert_eq!(first.cursor.project_after, 1);
    subscription.cursor = Some(first.cursor);

    let mut messages: Vec<_> = (0..7)
        .map(|id| {
            PeerMessage::chat(
                &assignment,
                &SharedChatItem {
                    id: format!("deletion-{id}"),
                    occurred_at_ms: Some(333),
                    event: SharedChatEvent::Delete {
                        message_id: format!("removed-{id}"),
                    },
                },
            )
            .unwrap()
        })
        .collect();
    messages.push(
        PeerMessage::project(
            "follow-report".into(),
            &EventInput {
                project_id: Some(project_id.clone()),
                source: "fixture".into(),
                occurred_at_ms: 444,
                event: ProjectEvent::Interaction {
                    event_id: "intent-follow".into(),
                    interaction_id: "fixture:wave".into(),
                    outcome: InteractionOutcome::Completed,
                },
            },
        )
        .unwrap(),
    );
    let next = PeerBatch {
        version: PROTOCOL_VERSION,
        workspace_id: workspace_id.clone(),
        messages,
    };
    assert_eq!(
        call(
            &app,
            "POST",
            path,
            Some(&peer.token),
            serde_json::to_value(next).unwrap(),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    let request = serde_json::to_value(&subscription).unwrap();
    let resumed: PeerSubscriptionPage = serde_json::from_value(
        value(
            call(
                &app,
                "POST",
                subscription_path,
                Some(&peer.token),
                request.clone(),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(resumed.more);
    assert_eq!(resumed.deliveries.len(), 1);
    assert_eq!(resumed.deliveries[0].message.occurred_at_ms, 444);
    assert_eq!(resumed.cursor.chat.after, 7);
    assert_eq!(resumed.cursor.project_after, 2);
    let repeated: PeerSubscriptionPage = serde_json::from_value(
        value(
            call(
                &app,
                "POST",
                subscription_path,
                Some(&peer.token),
                request,
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert_eq!(
        repeated.deliveries[0].message.id,
        resumed.deliveries[0].message.id
    );

    subscription.cursor = Some(resumed.cursor);
    let tail: PeerSubscriptionPage = serde_json::from_value(
        value(
            call(
                &app,
                "POST",
                subscription_path,
                Some(&peer.token),
                serde_json::to_value(&subscription).unwrap(),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(!tail.more);
    assert!(tail.deliveries.is_empty());
    assert_eq!(tail.cursor.chat.after, 8);
    let mut outdated = tail.cursor;
    outdated.chat.epoch = Some("previous-feed".into());
    subscription.cursor = Some(outdated);
    let recovered: PeerSubscriptionPage = serde_json::from_value(
        value(
            call(
                &app,
                "POST",
                subscription_path,
                Some(&peer.token),
                serde_json::to_value(&subscription).unwrap(),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(recovered.chat_gap);
    assert!(!recovered.project_gap);
    subscription.topics = vec!["chat.delete".into()];
    assert_eq!(
        call(
            &app,
            "POST",
            subscription_path,
            Some(&peer.token),
            serde_json::to_value(&subscription).unwrap(),
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn remote_chat_routes_both_ways_and_returns_only_the_selected_workers_receipt() {
    use acheflow_extension_api::client_execution::{
        CLIENT_EXECUTION_VERSION, Capability, ClientRegistration, Connection, ExecutionOutcome,
        ExecutionReceipt,
    };
    use acheflow_media_api::control::ControlRequest;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (_coordinator_directory, coordinator, coordinator_app, owner) = fixture();
    let (member_directory, member, member_app, member_owner) = fixture();
    let workspace = coordinator.host.runtime.saved_state().1.unwrap();
    let workspace_id = workspace.id.clone();
    *member.host.runtime.workspace.write().unwrap() = Some(workspace);
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listen.local_addr().unwrap());
    let invitation = value(
        call(
            &coordinator_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&owner),
            json!({"role":"live"}),
            None,
        )
        .await,
    )
    .await;
    let replace_command_workspace = Arc::new(AtomicBool::new(false));
    let transport = Router::new().fallback({
        let routes = coordinator_app.clone();
        let replace_command_workspace = replace_command_workspace.clone();
        move |request: Request| {
            let routes = routes.clone();
            let replace_command_workspace = replace_command_workspace.clone();
            async move {
                let exchange = request.uri().path() == remote_chat::PATH;
                let response = routes.oneshot(request).await.unwrap();
                if exchange
                    && response.status() == StatusCode::OK
                    && replace_command_workspace.load(Ordering::Acquire)
                {
                    let mut page = value(response).await;
                    if let Some(command) = page["take"]
                        .as_array_mut()
                        .and_then(|commands| commands.first_mut())
                    {
                        command["workspace_id"] = json!("foreign-workspace");
                        replace_command_workspace.store(false, Ordering::Release);
                    }
                    return Json(page).into_response();
                }
                response
            }
        }
    });
    let stop = crate::Shutdown::new();
    let task = tokio::spawn({
        let stop = stop.clone();
        let routes = transport;
        async move {
            axum::serve(listen, routes)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        }
    });
    let connected = call(
        &member_app,
        "POST",
        "/api/server-membership/connection",
        Some(&member_owner),
        json!({"coordinator_url":url,"code":invitation["code"],"name":"Live server"}),
        None,
    )
    .await;
    assert_eq!(connected.status(), StatusCode::OK);
    server_membership::refresh(&member).await;
    let remote_exchange = json!({
        "version":acheflow_media_api::remote_chat::VERSION,"workspace_id":"inactive-project","project_id":"a".repeat(64),"node_epoch":"test-epoch","senders":[],"outgoing":[],"reports":[],
    });
    let peer = member.registry.upstream().unwrap().token;
    for (token, status) in [
        (&owner, StatusCode::UNAUTHORIZED),
        (&peer, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            call(
                &coordinator_app,
                "POST",
                remote_chat::PATH,
                Some(token),
                remote_exchange.clone(),
                None,
            )
            .await
            .status(),
            status
        );
    }
    let reg = |name: &str| ClientRegistration {
        version: CLIENT_EXECUTION_VERSION,
        generation: 1,
        connections: vec![Connection {
            id: "connection".into(),
            provider: "fixture".into(),
            account_id: name.into(),
            channel_id: "channel".into(),
            channel_label: Some("Shared channel".into()),
            player_url: None,
            stream_id: None,
            capabilities: [Capability::ChatSend].into(),
        }],
    };
    let coordinator_actor = "server-coordinator";
    let member_actor = "server-member";
    for (access, actor) in [(&coordinator, coordinator_actor), (&member, member_actor)] {
        access.host.snapshot(0, 0);
        access
            .host
            .client_execution
            .lock()
            .unwrap()
            .register_server(&workspace_id, actor, reg(actor), now())
            .unwrap();
    }
    remote_chat::refresh(&coordinator).await;
    remote_chat::refresh(&member).await;
    remote_chat::refresh(&coordinator).await;
    let local = coordinator.registry.authenticate(&owner, now()).unwrap();
    let peer_session = member.registry.authenticate(&member_owner, now()).unwrap();
    for (app, key, receiver, sender) in [
        (&coordinator_app, &owner, &local, &peer_session),
        (&member_app, &member_owner, &peer_session, &local),
    ] {
        let body = json!({"server_id":sender.server_id,"user_id":sender.user.id,"project_id":receiver.project_id,"local_user":receiver.user.id});
        assert_eq!(
            call(
                app,
                "POST",
                "/api/access/links",
                Some(key),
                body.clone(),
                None
            )
            .await
            .status(),
            200
        );
        assert_eq!(
            value(
                call(
                    app,
                    "GET",
                    "/api/access/links",
                    Some(key),
                    json!(null),
                    None
                )
                .await
            )
            .await,
            json!([body])
        );
    }
    for (source, target, origin_actor, target_actor) in [
        (&coordinator, &member, coordinator_actor, member_actor),
        (&member, &coordinator, member_actor, coordinator_actor),
    ] {
        let state = source.host.snapshot(0, 0);
        let remote = state
            .chat_senders
            .into_iter()
            .find(|sender| {
                sender
                    .sender
                    .route
                    .as_ref()
                    .is_some_and(|route| route.server_id == target.server_id())
                    && sender.account_id == target_actor
            })
            .unwrap();
        let request_id = format!("{}:send-to-{target_actor}", now());
        let command = ControlRequest {
            project_id: state.project_id.clone().unwrap(),
            workspace_id: workspace_id.clone(),
            request_id: request_id.clone(),
            expected_revision: state.revision,
            action: ControlAction::SendChatAs {
                target: remote.target,
                sender: remote.sender,
                text: "Selected server only".into(),
            },
        };
        let actor = if source.server_id() == local.server_id {
            &local
        } else {
            &peer_session
        };
        for _ in 0..2 {
            source
                .host
                .execute_while(command.clone(), Some(actor), || true)
                .await
                .unwrap();
        }
        remote_chat::refresh(source).await;
        remote_chat::refresh(source).await;
        remote_chat::refresh(target).await;
        remote_chat::refresh(source).await;
        remote_chat::refresh(source).await;
        remote_chat::refresh(target).await;

        assert!(
            source
                .host
                .client_execution
                .lock()
                .unwrap()
                .claim(&workspace_id, origin_actor, 1, 10, now())
                .unwrap()
                .is_empty()
        );
        {
            let mut registry = target.host.client_execution.lock().unwrap();
            let claims = registry
                .claim(&workspace_id, target_actor, 1, 10, now())
                .unwrap();
            assert_eq!(claims.len(), 1);
            let claimed = &claims[0];
            assert_eq!(claimed.instruction.connection.account_id, target_actor);
            assert_eq!(
                claimed.instruction.action,
                acheflow_extension_api::client_execution::ClientAction::SendChat {
                    text: "Selected server only".into(),
                }
            );
            registry
                .report(
                    &workspace_id,
                    target_actor,
                    1,
                    ExecutionReceipt {
                        instruction_id: claimed.instruction.id.clone(),
                        lease: claimed.lease,
                        outcome: ExecutionOutcome::Sent,
                        external_id: Some("test-platform-message".into()),
                    },
                    now(),
                )
                .unwrap();
        }
        remote_chat::refresh(target).await;
        remote_chat::refresh(source).await;
        let result = source
            .host
            .snapshot(0, 100)
            .chat
            .entries
            .into_iter()
            .find(|entry| entry.message.message_id == request_id)
            .unwrap();
        assert_eq!(result.delivery[0].state, "sent");
        assert_eq!(
            result.delivery[0].external_id.as_deref(),
            Some("test-platform-message")
        );
    }

    let state = coordinator.host.snapshot(0, 0);
    let selected = state
        .chat_senders
        .into_iter()
        .find(|sender| sender.sender.route.is_some() && sender.account_id == member_actor)
        .unwrap();
    coordinator
        .host
        .execute_while(
            ControlRequest {
                project_id: state.project_id.clone().unwrap(),
                workspace_id: workspace_id.clone(),
                request_id: format!("{}:foreign-command", now()),
                expected_revision: state.revision,
                action: ControlAction::SendChatAs {
                    target: selected.target,
                    sender: selected.sender,
                    text: "Reject this command in the wrong workspace".into(),
                },
            },
            Some(&local),
            || true,
        )
        .await
        .unwrap();
    remote_chat::refresh(&coordinator).await;
    replace_command_workspace.store(true, Ordering::Release);
    remote_chat::refresh(&member).await;
    assert!(!replace_command_workspace.load(Ordering::Acquire));
    assert!(
        member
            .host
            .client_execution
            .lock()
            .unwrap()
            .claim(&workspace_id, member_actor, 1, 10, now())
            .unwrap()
            .is_empty()
    );

    let state = member.host.snapshot(0, 0);
    let selected = state
        .chat_senders
        .into_iter()
        .find(|sender| sender.sender.route.is_some() && sender.account_id == coordinator_actor)
        .unwrap();
    let pending = format!("{}:restart-pending", now());
    member
        .host
        .execute_while(
            ControlRequest {
                project_id: state.project_id.clone().unwrap(),
                workspace_id: workspace_id.clone(),
                request_id: pending.clone(),
                expected_revision: state.revision,
                action: ControlAction::SendChatAs {
                    target: selected.target,
                    sender: selected.sender,
                    text: "Survive an origin restart".into(),
                },
            },
            Some(&peer_session),
            || true,
        )
        .await
        .unwrap();
    drop(member_app);
    drop(member);
    let (fresh_host, _) = crate::control::tests::host();
    *fresh_host.runtime.workspace.write().unwrap() = coordinator.host.runtime.saved_state().1;
    let reopened = Access::open(member_directory.path(), fresh_host).unwrap();
    server_membership::refresh(&reopened).await;
    let restored = reopened.host.snapshot(0, 100).chat;
    assert!(restored.entries.iter().any(|entry| {
        entry
            .message
            .message_id
            .ends_with(":send-to-server-coordinator")
            && entry.delivery[0].state == "sent"
    }));
    assert!(restored.entries.iter().any(|entry| {
        entry.message.message_id == pending && entry.delivery[0].state == "pending"
    }));
    remote_chat::refresh(&reopened).await;
    remote_chat::refresh(&coordinator).await;
    // A persisted command and the old link alone cannot dispatch work.
    remote_chat::refresh(&coordinator).await;
    assert!(
        coordinator
            .host
            .client_execution
            .lock()
            .unwrap()
            .claim(&workspace_id, coordinator_actor, 1, 10, now())
            .unwrap()
            .is_empty()
    );
    remote_chat::refresh(&reopened).await;
    remote_chat::refresh(&reopened).await;
    remote_chat::refresh(&coordinator).await;
    let claims = coordinator
        .host
        .client_execution
        .lock()
        .unwrap()
        .claim(&workspace_id, coordinator_actor, 1, 10, now())
        .unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(
        claims[0].instruction.action,
        acheflow_extension_api::client_execution::ClientAction::SendChat {
            text: "Survive an origin restart".into(),
        }
    );
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn explicit_chat_sender_is_authorized_and_never_redirects_or_replays() {
    use acheflow_extension_api::client_execution::{
        CLIENT_EXECUTION_VERSION, Capability, CapabilityGrant, ClientRegistration, Connection,
    };
    use acheflow_media_api::control::ControlRequest;
    use serde_json::json;

    let (_directory, access, _, owner) = fixture();
    let host = &access.host;
    let workspace_id = host.runtime.saved_state().1.unwrap().id;
    let channel = |account: &str, can_read: bool| Connection {
        id: "connection".into(),
        provider: "fixture".into(),
        account_id: account.into(),
        channel_id: "channel".into(),
        channel_label: can_read.then(|| "Primary channel label".into()),
        player_url: None,
        stream_id: can_read.then(|| "live-stream".into()),
        capabilities: if can_read {
            [Capability::ChatRead, Capability::ChatSend].into()
        } else {
            [Capability::ChatSend].into()
        },
    };
    let primary = channel("studio-account", true);
    let secondary = channel("alternate-account", false);
    host.runtime
        .update_workspace(&workspace_id, |workspace| {
            workspace.client_capabilities = [&primary, &secondary]
                .into_iter()
                .map(|connection| CapabilityGrant {
                    provider: connection.provider.clone(),
                    account_id: connection.account_id.clone(),
                    channel_id: connection.channel_id.clone(),
                    capabilities: connection.capabilities.clone(),
                })
                .collect();
            Ok(())
        })
        .unwrap();
    host.snapshot(0, 0);
    let registration = |connection: Connection, generation| ClientRegistration {
        version: CLIENT_EXECUTION_VERSION,
        generation,
        connections: vec![connection],
    };
    host.client_execution
        .lock()
        .unwrap()
        .register_server(
            &workspace_id,
            "server-primary",
            registration(primary, 1),
            now(),
        )
        .unwrap();
    host.client_execution
        .lock()
        .unwrap()
        .register(
            &workspace_id,
            "alternate",
            registration(secondary.clone(), 1),
            now(),
        )
        .unwrap();

    let app = access.protect(
        Router::new()
            .merge(access.routes())
            .route(
                "/api/control/state",
                get(crate::control::snapshot).with_state(host.clone()),
            )
            .route(
                "/api/control/commands",
                post(crate::control::command).with_state(host.clone()),
            ),
    );
    let reader = paired(&app, &owner, &[P::ChatRead, P::ChatSend]).await;
    let operator = paired(&app, &owner, &[P::ServerChatSend]).await;
    let state = |token| call(&app, "GET", "/api/control/state", token, json!(null), None);
    let read: ControlSnapshot =
        serde_json::from_value(value(state(reader.token.as_deref()).await).await).unwrap();
    assert!(read.chat_senders.is_empty());
    let visible: ControlSnapshot =
        serde_json::from_value(value(state(operator.token.as_deref()).await).await).unwrap();
    assert_eq!(visible.channels.len(), 1);
    assert_eq!(
        visible.channels[0].stream_id.as_deref(),
        Some("live-stream")
    );
    assert_eq!(visible.channels[0].label, "Primary channel label");
    assert_eq!(visible.chat_senders.len(), 2);
    let selected = visible
        .chat_senders
        .iter()
        .find(|item| item.account_id == "alternate-account")
        .unwrap();
    let request = |suffix: &str, action| ControlRequest {
        project_id: host.snapshot(0, 0).project_id.unwrap(),
        workspace_id: workspace_id.clone(),
        request_id: format!("{}:{suffix}", now()),
        expected_revision: host.snapshot(0, 0).revision,
        action,
    };
    let command = |token, body| call(&app, "POST", "/api/control/commands", token, body, None);
    let action = ControlAction::SendChatAs {
        target: selected.target.clone(),
        sender: selected.sender.clone(),
        text: "Send with alternate".into(),
    };
    let denied = json!(request("denied", action.clone()));
    assert_eq!(
        command(reader.token.as_deref(), denied).await.status(),
        StatusCode::FORBIDDEN
    );
    let ambiguous = json!(request(
        "unselected",
        ControlAction::SendChat {
            targets: vec![selected.target.clone()],
            text: "No implicit sender".into(),
        }
    ));
    assert_eq!(
        command(operator.token.as_deref(), ambiguous).await.status(),
        StatusCode::OK
    );
    assert!(
        host.client_execution
            .lock()
            .unwrap()
            .instructions(&workspace_id, now())
            .is_empty()
    );
    let body = json!(request("explicit", action.clone()));
    for _ in 0..2 {
        assert_eq!(
            command(operator.token.as_deref(), body.clone())
                .await
                .status(),
            StatusCode::OK
        );
    }
    {
        let mut registry = host.client_execution.lock().unwrap();
        assert!(
            registry
                .claim(&workspace_id, "server-primary", 1, 10, now())
                .unwrap()
                .is_empty()
        );
        let alternate = registry
            .claim(&workspace_id, "alternate", 1, 10, now())
            .unwrap();
        assert_eq!(alternate.len(), 1);
        assert_eq!(
            alternate[0].instruction.connection.account_id,
            "alternate-account"
        );
        registry
            .unregister(&workspace_id, "alternate", 1, now())
            .unwrap();
        registry
            .register(
                &workspace_id,
                "alternate",
                registration(secondary, 2),
                now(),
            )
            .unwrap();
    }
    let stale = command(operator.token.as_deref(), json!(request("stale", action))).await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    assert!(
        value(stale).await["error"]["message"]
            .as_str()
            .unwrap()
            .contains("selected chat sender")
    );
    let mut registry = host.client_execution.lock().unwrap();
    assert!(
        registry
            .claim(&workspace_id, "server-primary", 1, 10, now())
            .unwrap()
            .is_empty()
    );
    assert!(
        registry
            .claim(&workspace_id, "alternate", 2, 10, now())
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn project_transfer_checks_revisions_keeps_bindings_and_restores_saved_copy() {
    use acheflow_media_api::{
        server_workspace::{
            ProjectCopySummary, ProjectSourceBindingPlan, ProjectTransferReview,
            SavedExecutorRules, SharedExecutorRules,
        },
        visual::SourceKind,
        workspace::Orientation,
    };
    use serde_json::json;

    let (_coordinator_dir, coordinator, coordinator_app, coordinator_owner) = fixture();
    let (member_dir, member, member_app, member_owner) = fixture();
    let mut origin = coordinator.host.runtime.saved_state().1.unwrap();
    origin.name = "Broadcast layout".into();
    origin.sources.clear();
    origin.scenes.clear();
    origin.horizontal_scene = None;
    origin.vertical_scene = None;
    origin.add_source();
    origin.sources[0].url = "rtmp://private-origin.invalid:1935/dedicated".into();
    origin.sources[0].key = "coordinator-ingest-secret".into();
    origin.add_source();
    origin.horizontal.outputs = vec![serde_json::from_value(json!({
        "name":"Remote destination","url":"rtmp://private-output.invalid/live","key":"coordinator-output-secret",
        "resolution":{"width":1280,"height":720},"quality":"Standard","codec":"h264",
        "bitrate_kbps":3000,"enabled":false
    })).unwrap()];
    let scene = origin.add_scene(Orientation::Horizontal);
    origin.add_layer(scene, origin.sources[0].id);
    origin.add_layer(scene, origin.sources[1].id);
    origin.set_active(Orientation::Horizontal, Some(scene));
    origin.edit_revision = coordinator.host.runtime.saved_state().0;
    coordinator
        .host
        .runtime
        .install(origin.clone(), false)
        .await
        .unwrap();
    let rules = json!({"mode":"restricted","grants":[
        {"provider":"fixture","account_id":"collector","channel_id":"channel","capabilities":["chat.read"]},
        {"provider":"fixture","account_id":"sender","channel_id":"channel","capabilities":["chat.send"]}
    ]});
    let update = json!({"workspace_id":origin.id,"project_id":origin.project_id,"revision":coordinator.host.runtime.saved_state().0,"rules":rules});
    let response = call(
        &coordinator_app,
        "PUT",
        project_transfer::RULES,
        Some(&coordinator_owner),
        update.clone(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let published: SavedExecutorRules = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(
        call(
            &coordinator_app,
            "PUT",
            project_transfer::RULES,
            Some(&coordinator_owner),
            update,
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    let mut local = origin.clone();
    local.name = "Member layout".into();
    local.sources[0].kind = SourceKind::Camera {
        device_id: "member-camera-identity".into(),
        mode: None,
        mirrored: true,
    };
    local.sources[0].url.clear();
    local.sources[0].key.clear();
    local.sources[1].url = "rtmp://private-member.invalid:1935/live".into();
    local.sources[1].key = "member-ingest-secret".into();
    local.add_source();
    local.add_source();
    local.horizontal.outputs[0].url = "rtmp://member-output.invalid/live".into();
    local.horizontal.outputs[0].key = "member-output-secret".into();
    local.client_capabilities = serde_json::from_value(json!([
        {"provider":"fixture","account_id":"collector","channel_id":"channel","capabilities":["chat.read","chat.send"]},
        {"provider":"fixture","account_id":"local-other","channel_id":"another-channel","capabilities":["chat.read"]}
    ])).unwrap();
    local.callback_proxy_url = "https://member-callback.invalid".into();
    let store_path = member_dir.path().with_extension("live-workspace");
    member
        .host
        .runtime
        .attach_store(
            crate::workspace_store::Store::open(store_path.clone(), &member.server_id()).unwrap(),
        )
        .unwrap();
    local.edit_revision = 0;
    member
        .host
        .runtime
        .install(local.clone(), false)
        .await
        .unwrap();
    let initial_target_revision = member.host.runtime.saved_state().0;

    let invite = value(
        call(
            &coordinator_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&coordinator_owner),
            json!({"role":"moderation"}),
            None,
        )
        .await,
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator_url = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = crate::Shutdown::new();
    let http = tokio::spawn({
        let app = coordinator_app.clone();
        let wait = shutdown.clone();
        async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(wait.cancelled_owned())
                .await
                .unwrap();
        }
    });
    let connect = call(
        &member_app,
        "POST",
        "/api/server-membership/connection",
        Some(&member_owner),
        json!({"coordinator_url":coordinator_url,"code":invite["code"],"name":"Member"}),
        None,
    )
    .await;
    assert_eq!(connect.status(), StatusCode::OK);
    let response = call(
        &member_app,
        "PUT",
        project_transfer::RULES,
        Some(&member_owner),
        json!({"workspace_id":origin.id,"project_id":origin.project_id,"revision":initial_target_revision,"rules":rules}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let no_workspace = paired(&member_app, &member_owner, &[P::AccessManage]).await;
    let transfer = project_transfer::TRANSFER;
    assert_eq!(
        call(
            &member_app,
            "GET",
            transfer,
            no_workspace.token.as_deref(),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &coordinator_app,
            "GET",
            project_transfer::EXPORT,
            Some(&coordinator_owner),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let peer = member.registry.upstream().unwrap().token;
    let response = call(
        &coordinator_app,
        "GET",
        project_transfer::EXPORT,
        Some(&peer),
        json!(null),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let wire = value(response).await.to_string();
    for secret in [
        "private-origin",
        "coordinator-ingest-secret",
        "private-output",
        "coordinator-output-secret",
        "server_integrations",
        "callback_proxy_url",
        "channel_permissions",
        "outputs",
    ] {
        assert!(!wire.contains(secret), "{secret}");
    }

    async fn review(app: &Router, owner: &str) -> ProjectTransferReview {
        let response = call(
            app,
            "GET",
            project_transfer::TRANSFER,
            Some(owner),
            serde_json::Value::Null,
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_value(value(response).await).unwrap()
    }

    let first = review(&member_app, &member_owner).await;
    assert_eq!(first.executor_rules.as_ref(), Some(&published.rules));
    assert_eq!(first.missing_bindings, [origin.sources[0].name.clone()]);
    assert_eq!(first.transfer.target_revision, initial_target_revision);
    coordinator
        .host
        .runtime
        .update_workspace(&origin.id, |workspace| {
            workspace.name = "Broadcast layout 2".into();
            Ok(())
        })
        .unwrap();
    let response = call(
        &member_app,
        "POST",
        transfer,
        Some(&member_owner),
        json!(first.transfer),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let stale_target = review(&member_app, &member_owner).await;
    member
        .host
        .runtime
        .update_workspace(&origin.id, |workspace| {
            workspace.name = "Member layout edited locally".into();
            Ok(())
        })
        .unwrap();
    let initial_target_revision = member.host.runtime.saved_state().0;
    let response = call(
        &member_app,
        "POST",
        transfer,
        Some(&member_owner),
        json!(stale_target.transfer),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let fresh = review(&member_app, &member_owner).await;
    let body = json!(fresh.transfer);
    let response = call(
        &member_app,
        "POST",
        transfer,
        Some(&member_owner),
        body.clone(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved: ProjectCopySummary = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(saved.project.name, "Broadcast layout 2");
    assert_eq!(member.host.runtime.saved_state().0, initial_target_revision);
    assert_eq!(
        member.host.runtime.saved_state().1.unwrap().name,
        "Member layout edited locally"
    );
    assert_eq!(
        call(
            &member_app,
            "POST",
            transfer,
            Some(&member_owner),
            body,
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    coordinator
        .host
        .runtime
        .update_workspace(&origin.id, |workspace| {
            workspace.name = "Broadcast layout 3".into();
            Ok(())
        })
        .unwrap();
    let next = review(&member_app, &member_owner).await;
    let response = call(
        &member_app,
        "POST",
        transfer,
        Some(&member_owner),
        json!(next.transfer),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let updated: ProjectCopySummary = serde_json::from_value(value(response).await).unwrap();
    assert!(updated.can_restore);

    drop(member_app);
    drop(member);
    let (member_host, _) = crate::control::tests::host();
    let member = Access::open(member_dir.path(), member_host).unwrap();
    member
        .host
        .runtime
        .attach_store(
            crate::workspace_store::Store::open(store_path.clone(), &member.server_id()).unwrap(),
        )
        .unwrap();
    let member_app = member.protect(member.routes());
    let rollback = json!({"workspace_id":origin.id,"project_id":origin.project_id,"copy_revision":updated.revision,"target_revision":initial_target_revision});
    let response = call(
        &member_app,
        "POST",
        project_transfer::RESTORE,
        Some(&member_owner),
        rollback,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let restored: ProjectCopySummary = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(restored.project.name, saved.project.name);
    assert_eq!(restored.revision, updated.revision + 1);
    server_membership::refresh(&member).await;
    let (synced_revision, synced_workspace) = member.host.runtime.saved_state();
    let synced_workspace = synced_workspace.unwrap();
    assert_eq!(synced_revision, initial_target_revision + 1);
    assert_eq!(synced_workspace.executor_rules, published.rules);
    assert_eq!(synced_workspace.sources, local.sources);
    assert_eq!(
        synced_workspace.horizontal.outputs,
        local.horizontal.outputs
    );
    assert_eq!(
        synced_workspace.client_capabilities,
        local.client_capabilities
    );
    let cached = member.registry.upstream().unwrap();

    use acheflow_extension_api::client_execution::{
        CLIENT_EXECUTION_VERSION, Capability, ClientAction, ClientRegistration, Connection,
        InstructionRequest, InstructionState,
    };
    member.host.snapshot(0, 0);
    let actor = "server-sender";
    let now = now();
    let queued = format!("{now}:sync-revocation");
    {
        let mut registry = member.host.client_execution.lock().unwrap();
        registry
            .register_server(
                &origin.id,
                actor,
                ClientRegistration {
                    version: CLIENT_EXECUTION_VERSION,
                    generation: 1,
                    connections: vec![Connection {
                        id: "send".into(),
                        provider: "fixture".into(),
                        account_id: "sender".into(),
                        channel_id: "channel".into(),
                        channel_label: None,
                        player_url: None,
                        stream_id: None,
                        capabilities: [Capability::ChatSend].into(),
                    }],
                },
                now,
            )
            .unwrap();
        registry
            .enqueue(
                &origin.id,
                InstructionRequest {
                    id: queued.clone(),
                    request_id: None,
                    client_id: actor.into(),
                    generation: 1,
                    connection_id: "send".into(),
                    action: ClientAction::SendChat {
                        text: "Queued under earlier policy".into(),
                    },
                    expires_at_ms: now + 30_000,
                },
                now,
            )
            .unwrap();
    }

    let revoked = SharedExecutorRules::Restricted { grants: Vec::new() };
    let response = call(
        &coordinator_app, "PUT", project_transfer::RULES, Some(&coordinator_owner),
        json!({"workspace_id":origin.id,"project_id":origin.project_id,"revision":coordinator.host.runtime.saved_state().0,"rules":revoked}), None,
    ).await;
    assert_eq!(response.status(), StatusCode::OK);
    server_membership::refresh(&member).await;
    let initial_target_revision = member.host.runtime.saved_state().0;
    assert_eq!(initial_target_revision, synced_revision + 1);
    {
        let mut registry = member.host.client_execution.lock().unwrap();
        assert_eq!(
            registry
                .instruction(&origin.id, &queued, now)
                .unwrap()
                .state,
            InstructionState::Cancelled
        );
        assert!(registry.connections(&origin.id, now).is_empty());
    }

    let (_, signed_voters, attestation) = coordinator
        .registry
        .peer_roster(&member.registry.upstream().unwrap().token, 2)
        .unwrap();
    let accepted = member
        .registry
        .accept_upstream_snapshot(
            acheflow_media_api::server_membership::PeerSnapshot {
                roster: cached.roster.unwrap(),
                saved_project: cached.saved_project,
                executor_rules: Some(published.rules.clone()),
                message_support: Vec::new(),
                workspace_voters: signed_voters.clone(),
                directory_authority: Some(attestation.clone()),
            },
            tokio::time::Instant::now(),
        )
        .unwrap();
    assert!(accepted.is_none());
    let latest = member.registry.upstream().unwrap();
    assert!(
        member
            .registry
            .accept_upstream_snapshot(
                acheflow_media_api::server_membership::PeerSnapshot {
                    roster: latest.roster.unwrap(),
                    saved_project: latest.saved_project,
                    executor_rules: Some(SharedExecutorRules::Local),
                    message_support: Vec::new(),
                    workspace_voters: signed_voters,
                    directory_authority: Some(attestation),
                },
                tokio::time::Instant::now(),
            )
            .is_err()
    );
    server_membership::refresh(&member).await;
    assert_eq!(member.host.runtime.saved_state().0, initial_target_revision);
    let (disk_revision, disk_workspace) =
        crate::workspace_store::Store::open(store_path, &member.server_id())
            .unwrap()
            .load()
            .unwrap();
    assert_eq!(disk_revision, initial_target_revision);
    assert_eq!(disk_workspace.unwrap().executor_rules, revoked);
    let plan_path = format!(
        "{}?workspace_id={}&project_id={}&copy_revision={}&target_revision={}",
        project_transfer::BINDINGS,
        origin.id,
        origin.project_id,
        restored.revision,
        initial_target_revision
    );
    let result = call(
        &member_app,
        "GET",
        &plan_path,
        Some(&member_owner),
        json!(null),
        None,
    )
    .await;
    assert_eq!(result.status(), StatusCode::OK);
    let wire = value(result).await;
    for private in [
        "member-camera-identity",
        "private-member",
        "member-ingest-secret",
        "member-output-secret",
    ] {
        assert!(!wire.to_string().contains(private));
    }
    let binding_plan: Vec<ProjectSourceBindingPlan> = serde_json::from_value(wire).unwrap();
    assert_eq!(binding_plan[0].selected, None);
    assert_eq!(binding_plan[1].selected, Some(2));
    assert_eq!(
        binding_plan[0]
            .choices
            .iter()
            .map(|choice| choice.id)
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );

    let mut apply = json!({"workspace_id":origin.id,"project_id":origin.project_id,"copy_revision":restored.revision,"target_revision":initial_target_revision});
    for invalid in [
        json!([]),
        json!([{"source_id":1,"local_source_id":1}]),
        json!([{"source_id":1,"local_source_id":2},{"source_id":2,"local_source_id":2}]),
    ] {
        apply["bindings"] = invalid;
        assert_eq!(
            call(
                &member_app,
                "POST",
                project_transfer::APPLY,
                Some(&member_owner),
                apply.clone(),
                None,
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(member.host.runtime.saved_state().0, initial_target_revision);
    }
    apply["bindings"] =
        json!([{"source_id":1,"local_source_id":2},{"source_id":2,"local_source_id":3}]);
    let response = call(
        &member_app,
        "POST",
        project_transfer::APPLY,
        Some(&member_owner),
        apply,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (revision, applied) = member.host.runtime.saved_state();
    let applied = applied.unwrap();
    assert_eq!(revision, initial_target_revision + 1);
    assert_eq!(applied.name, saved.project.name);
    assert_eq!(applied.sources.len(), 4);
    for (shared_index, local_index) in [(0, 1), (1, 2)] {
        let source = &applied.sources[shared_index];
        assert_eq!(source.id, origin.sources[shared_index].id);
        assert_eq!(source.key, local.sources[local_index].key);
        assert_eq!(source.url, local.sources[local_index].url);
    }
    let mut camera = local.sources[0].clone();
    camera.id = 3;
    assert_eq!(applied.sources[2], camera);
    assert_eq!(applied.sources[3], local.sources[3]);
    assert_eq!(applied.horizontal.outputs, local.horizontal.outputs);
    assert_eq!(applied.callback_proxy_url, local.callback_proxy_url);
    assert_eq!(applied.horizontal_scene, Some(scene));
    let coordinator_scenes = coordinator.host.runtime.saved_state().1.unwrap().scenes;
    assert_eq!(applied.scenes, coordinator_scenes);
    assert_eq!(applied.executor_rules, revoked);
    assert_eq!(applied.client_capabilities, local.client_capabilities);
    let mut ordinary_import = applied;
    ordinary_import.executor_rules = SharedExecutorRules::Local;
    member
        .host
        .runtime
        .install(ordinary_import, false)
        .await
        .unwrap();
    let reopened = member.host.runtime.saved_state().1.unwrap();
    assert_eq!(reopened.executor_rules, revoked);

    let (revision, foreign) = coordinator.host.runtime.saved_state();
    let mut foreign = foreign.unwrap();
    foreign.id = "different-project".into();
    foreign.edit_revision = revision;
    coordinator
        .host
        .runtime
        .install(foreign, false)
        .await
        .unwrap();
    coordinator
        .host
        .runtime
        .update_workspace("different-project", |workspace| {
            workspace.executor_rules = SharedExecutorRules::Local;
            Ok(())
        })
        .unwrap();
    server_membership::refresh(&member).await;
    let own = member.host.runtime.saved_state().1.unwrap();
    assert_eq!(own.id, origin.id);
    assert_eq!(own.executor_rules, revoked);

    shutdown.cancel();
    http.await.unwrap();
}

#[tokio::test]
async fn team_chat_keeps_identity_permissions_and_deduplication_across_servers() {
    use acheflow_media_api::{
        peer_messages::{ActiveWorkspace, PeerSubscriptionPage, TEAM_CHAT},
        project_events::{EventPage, ProjectEvent},
        workspace::Workspace,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let (coordinator_dir, coordinator, coordinator_app, coordinator_owner) = fixture();
    let (_member_dir, member, member_app, member_owner) = fixture();
    let workspace = coordinator
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .clone()
        .unwrap();
    *member.host.runtime.workspace.write().unwrap() = Some(workspace.clone());
    let invite = value(
        call(
            &coordinator_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&coordinator_owner),
            json!({"role":"moderation"}),
            None,
        )
        .await,
    )
    .await;
    let route = Arc::new(std::sync::RwLock::new(coordinator_app.clone()));
    let drop_ack = Arc::new(AtomicBool::new(true));
    let reports = Arc::new(AtomicUsize::new(0));
    let transport = Router::new().fallback({
        let route = route.clone();
        let reports = reports.clone();
        move |request: Request| {
            let app = route.read().unwrap().clone();
            let drop_ack = drop_ack.clone();
            let reports = reports.clone();
            async move {
                let report = request.uri().path() == peer_messages::PATH;
                if report {
                    reports.fetch_add(1, Ordering::Relaxed);
                }
                let response = app.oneshot(request).await.unwrap();
                if report
                    && response.status() == StatusCode::OK
                    && drop_ack.swap(false, Ordering::AcqRel)
                {
                    return (StatusCode::BAD_GATEWAY, [(header::CONNECTION, "close")])
                        .into_response();
                }
                response
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator_url = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = crate::Shutdown::new();
    let task = tokio::spawn({
        let wait = shutdown.clone();
        async move {
            axum::serve(listener, transport)
                .with_graceful_shutdown(wait.cancelled_owned())
                .await
                .unwrap();
        }
    });
    let response = call(
        &member_app,
        "POST",
        "/api/server-membership/connection",
        Some(&member_owner),
        json!({"coordinator_url":coordinator_url,"code":invite["code"],"name":"Moderation"}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let sender = paired(&member_app, &member_owner, &[P::TeamChatSend]).await;
    let reader = paired(&member_app, &member_owner, &[P::TeamChatRead]).await;
    let visitor = paired(
        &member_app,
        &member_owner,
        &[P::InteractiveView, P::ChatRead, P::ChatSend],
    )
    .await;
    let path = "/api/project-team-chat";
    let query = format!(
        "/api/project-events?workspace_id={}&project_id={}",
        workspace.id, workspace.project_id
    );
    let team = format!(
        "/api/project-events?workspace_id={}&kind=team_chat",
        workspace.id
    );
    let message =
        json!({"workspace_id":workspace.id, "id":"team-request", "text":"Ready to go live."});

    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            reader.token.as_deref(),
            message.clone(),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &member_app,
            "GET",
            &team,
            sender.token.as_deref(),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &member_app,
            "GET",
            &team,
            visitor.token.as_deref(),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let mut forged = message.clone();
    forged["author"] = json!("Another user");
    assert!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            forged,
            None
        )
        .await
        .status()
        .is_client_error()
    );
    let mut other_project = message.clone();
    other_project["workspace_id"] = json!("other-project");
    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            other_project,
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            message.clone(),
            None
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    *route.write().unwrap() = Router::new();
    drop(coordinator_app);
    drop(coordinator);
    let (fresh_host, _) = crate::control::tests::host();
    *fresh_host.runtime.workspace.write().unwrap() = Some(workspace.clone());
    let restarted = Access::open(coordinator_dir.path(), fresh_host).unwrap();
    let restarted_app = restarted.protect(restarted.routes());
    *route.write().unwrap() = restarted_app.clone();

    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            message.clone(),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    let page = call(
        &member_app,
        "GET",
        &team,
        reader.token.as_deref(),
        json!(null),
        None,
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    let page: EventPage = serde_json::from_value(value(page).await).unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].server_id, member.server_id());
    assert!(matches!(&page.records[0].input.event,
        ProjectEvent::TeamChat { message } if message.user_id == sender.session.user.id
            && message.author == sender.session.user.name && message.text == "Ready to go live."
    ));
    let ordinary: EventPage = serde_json::from_value(
        value(
            call(
                &member_app,
                "GET",
                &query,
                visitor.token.as_deref(),
                json!(null),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(ordinary.records.is_empty());

    let peer = member.registry.upstream().unwrap().token;
    let request = json!({"version":1,"workspace_id":workspace.id,"topics":[TEAM_CHAT]});
    let subscription: PeerSubscriptionPage = serde_json::from_value(
        value(
            call(
                &restarted_app,
                "POST",
                peer_subscriptions::PATH,
                Some(&peer),
                request,
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(subscription.unsupported.is_empty());
    assert_eq!(subscription.deliveries.len(), 1);
    assert_eq!(subscription.deliveries[0].message.topic, TEAM_CHAT);
    assert_eq!(
        call(
            &restarted_app,
            "POST",
            path,
            Some(&coordinator_owner),
            message,
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    let page: EventPage = serde_json::from_value(
        value(
            call(
                &member_app,
                "GET",
                &team,
                reader.token.as_deref(),
                json!(null),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert_eq!(page.records.len(), 2);

    server_membership::refresh(&member).await;
    let alternate = Workspace {
        id: "another-workspace".into(),
        edit_revision: member.host.runtime.saved_state().0,
        ..workspace.clone()
    };
    member
        .host
        .runtime
        .install(alternate.clone(), false)
        .await
        .unwrap();
    // Saving a different workspace wakes discovery without waiting for its periodic tick.
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        member.host.runtime.workspace_changed.notified(),
    )
    .await
    .unwrap();
    server_membership::refresh(&member).await;

    let status: acheflow_media_api::server_membership::ServerConnection = serde_json::from_value(
        value(
            call(
                &restarted_app,
                "GET",
                "/api/server-membership/connection",
                Some(&coordinator_owner),
                json!(null),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(
        status
            .roster
            .as_ref()
            .unwrap()
            .members
            .iter()
            .any(|entry| entry.id == member.server_id())
    );
    let groups = status.active_workspace_groups();
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[workspace.id.as_str()],
        [restarted.server_id().as_str()]
    );
    assert_eq!(groups[alternate.id.as_str()], [member.server_id().as_str()]);
    assert_eq!(
        status
            .message_support
            .into_iter()
            .find(|entry| entry.server_id == member.server_id())
            .unwrap()
            .workspace,
        Some(ActiveWorkspace::Active {
            id: alternate.id.clone()
        })
    );

    let voter_path = format!("/api/server-membership/workspaces/{}/voters", alternate.id);
    let change = json!({"expected_revision":0,"server_ids":[member.server_id()]});
    assert_eq!(
        call(
            &restarted_app,
            "PUT",
            &voter_path,
            Some(&coordinator_owner),
            change,
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    server_membership::refresh(&member).await;
    let member_status: acheflow_media_api::server_membership::ServerConnection =
        serde_json::from_value(
            value(
                call(
                    &member_app,
                    "GET",
                    "/api/server-membership/connection",
                    Some(&member_owner),
                    json!(null),
                    None,
                )
                .await,
            )
            .await,
        )
        .unwrap();
    assert_eq!(
        member_status.workspace_voters[&alternate.id].server_ids,
        [member.server_id()]
    );
    assert!(!member_status.workspace_voters.contains_key(&workspace.id));

    let transmitted = reports.load(Ordering::Relaxed);
    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            json!({"workspace_id":alternate.id,"id":"blocked","text":"Different workspace"}),
            None
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(reports.load(Ordering::Relaxed), transmitted);

    let original = Workspace {
        edit_revision: member.host.runtime.saved_state().0,
        ..workspace.clone()
    };
    member.host.runtime.install(original, false).await.unwrap();
    server_membership::refresh(&member).await;
    assert_eq!(
        call(
            &member_app,
            "POST",
            path,
            sender.token.as_deref(),
            json!({"workspace_id":workspace.id,"id":"restored","text":"Back in this workspace"}),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );

    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn filtered_monitor_responses_keep_cross_origin_headers() {
    let (_directory, access, _, owner) = fixture();
    let origin = axum::http::HeaderValue::from_static("https://studio.example");
    let routes = Router::new()
        .route(
            "/api/live/status",
            get(|| async { Json(LiveStatus::default()) }),
        )
        .route(
            "/api/control/state",
            get(|| async { Json(ControlSnapshot::default()) }),
        )
        .layer(tower_http::cors::CorsLayer::new().allow_origin(origin.clone()));
    let app = access.protect(routes);
    for path in ["/api/live/status", "/api/control/state"] {
        let response = call(
            &app,
            "GET",
            path,
            Some(&owner),
            serde_json::Value::Null,
            Some("https://studio.example"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&origin)
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
}

#[tokio::test]
async fn project_history_keeps_relay_stops_in_the_originating_workspace() {
    use acheflow_media_api::{
        project_events::{EventPage, ProjectEvent, RunTransition},
        relay::RelayInput,
        workspace::Workspace,
    };
    use serde_json::json;

    let (_directory, access, app, owner) = fixture();
    let runtime = &access.host.runtime;
    let mut origin = runtime.saved_state().1.unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let start = || {
        call(
            &app,
            "POST",
            "/api/relay",
            Some(&owner),
            json!({
                "input":"rtmp", "port":port, "stream_key":"fixture-private-key",
                "outputs":[{"destination":"rtmp://127.0.0.1:1/live/fixture-private-destination"}]
            }),
            None,
        )
    };
    assert_eq!(start().await.status(), StatusCode::OK);
    assert_eq!(start().await.status(), StatusCode::CONFLICT);

    let other = Workspace {
        id: origin.id.clone(),
        edit_revision: runtime.saved_state().0,
        ..Default::default()
    };
    let other_id = other.target();
    runtime.install(other, false).await.unwrap();
    let previews = call(
        &app,
        "GET",
        "/api/relay/preview",
        Some(&owner),
        json!(null),
        None,
    )
    .await;
    assert_eq!(previews.status(), StatusCode::OK);
    assert_eq!(value(previews).await, json!([]));
    let route = format!("/api/relay/rtmp/{port}");
    for _ in 0..2 {
        assert_eq!(
            call(&app, "DELETE", &route, Some(&owner), json!(null), None)
                .await
                .status(),
            StatusCode::OK
        );
    }

    project_events::flush(&access).await;
    let history = async |target: acheflow_media_api::server_workspace::ProjectTarget| {
        let path = format!(
            "/api/project-events?workspace_id={}&project_id={}&kind=relay_route",
            target.workspace_id, target.project_id
        );
        let response = call(&app, "GET", &path, Some(&owner), json!(null), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        value(response).await
    };
    let other_history: EventPage = serde_json::from_value(history(other_id).await).unwrap();
    assert!(other_history.records.is_empty());

    origin.edit_revision = runtime.saved_state().0;
    let origin_id = origin.target();
    assert_eq!(
        access
            .registry
            .staged_project_events(&origin.id, &origin.project_id, &access.server_id())
            .unwrap()
            .len(),
        2
    );
    runtime.install(origin, false).await.unwrap();
    assert_eq!(start().await.status(), StatusCode::OK);
    assert_eq!(
        call(
            &app,
            "DELETE",
            "/api/relay",
            Some(&owner),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    project_events::flush(&access).await;

    let document = history(origin_id).await;
    assert!(!document.to_string().contains("fixture-private"));
    let page: EventPage = serde_json::from_value(document).unwrap();
    assert_eq!(page.records.len(), 4);
    let mut runs = BTreeSet::new();
    for pair in page.records.as_chunks::<2>().0 {
        let ProjectEvent::RelayRoute { run_id, .. } = &pair[0].input.event else {
            panic!("expected a relay route record");
        };
        assert!(runs.insert(run_id));
        for (record, transition) in pair
            .iter()
            .zip([RunTransition::Started, RunTransition::Stopped])
        {
            assert_eq!(
                record.input.event,
                ProjectEvent::RelayRoute {
                    run_id: run_id.clone(),
                    input: RelayInput::Rtmp,
                    port,
                    transition,
                }
            );
        }
    }
}

#[tokio::test]
async fn project_history_records_real_live_format_transitions_once() {
    use acheflow_media_api::{
        project_events::{EventPage, ProjectEvent, RunTransition},
        workspace::{Orientation, Resolution, Workspace},
    };
    use serde_json::json;

    let (_directory, access, app, owner) = fixture();
    let runtime = &access.host.runtime;
    let mut workspace = Workspace {
        edit_revision: runtime.saved_state().0,
        ..Workspace::default()
    };
    let horizontal = workspace.add_scene(Orientation::Horizontal);
    let vertical = workspace.add_scene(Orientation::Vertical);
    workspace.resize_base(
        Orientation::Horizontal,
        Resolution {
            width: 160,
            height: 90,
        },
    );
    workspace.resize_base(
        Orientation::Vertical,
        Resolution {
            width: 90,
            height: 160,
        },
    );
    let workspace_id = workspace.id.clone();
    let project_id = workspace.project_id.clone();
    runtime.install(workspace, false).await.unwrap();

    let start = || {
        call(
            &app,
            "POST",
            "/api/live/format/start",
            Some(&owner),
            json!({
                "workspace_id":workspace_id, "project_id":project_id, "expected_revision":runtime.saved_state().0,
                "scenes":[horizontal, vertical], "preview_only":true,
            }),
            None,
        )
    };
    assert_eq!(start().await.status(), StatusCode::OK);
    assert_eq!(start().await.status(), StatusCode::CONFLICT);
    let stop_vertical = || {
        call(
            &app,
            "POST",
            "/api/live/format/stop",
            Some(&owner),
            json!({
                "workspace_id":workspace_id, "project_id":project_id, "orientation":"vertical",
            }),
            None,
        )
    };
    assert_eq!(stop_vertical().await.status(), StatusCode::OK);
    assert_eq!(stop_vertical().await.status(), StatusCode::OK);
    runtime.stop().await;
    runtime.stop().await;

    project_events::flush(&access).await;
    let path = format!(
        "/api/project-events?workspace_id={workspace_id}&project_id={project_id}&kind=live_format"
    );
    let response = call(&app, "GET", &path, Some(&owner), json!(null), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page: EventPage = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(page.records.len(), 4);
    for (orientation, start, stop) in [
        (Orientation::Horizontal, 0, 3),
        (Orientation::Vertical, 1, 2),
    ] {
        let started = &page.records[start].input.event;
        let stopped = &page.records[stop].input.event;
        let ProjectEvent::LiveFormat { run_id, .. } = started else {
            panic!("expected a Live format record");
        };
        assert_eq!(
            *started,
            ProjectEvent::LiveFormat {
                run_id: run_id.clone(),
                orientation,
                transition: RunTransition::Started,
            }
        );
        assert_eq!(
            *stopped,
            ProjectEvent::LiveFormat {
                run_id: run_id.clone(),
                orientation,
                transition: RunTransition::Stopped,
            }
        );
    }
}

#[tokio::test]
async fn project_history_keeps_guest_donations_and_interaction_outcomes_without_replaying() {
    use acheflow_extension_api::{integration::Interaction, interaction::PollRequest};
    use acheflow_media_api::{
        control::{ControlAction, ControlRequest},
        project_events::{EventKind, EventPage, EventQuery, InteractionOutcome, ProjectEvent},
    };
    use serde_json::json;
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    let coordinator_dir = Directory::new();
    let member_dir = Directory::new();
    let (member_host, workspace) = crate::integration_tests::host(&["alpha"]);
    let (coordinator_host, _) = crate::integration_tests::host(&[]);
    *coordinator_host.runtime.workspace.write().unwrap() = Some(workspace.clone());
    let coordinator = Access::open(coordinator_dir.path(), coordinator_host.clone()).unwrap();
    let member = Access::open(member_dir.path(), member_host.clone()).unwrap();
    let coordinator_app = coordinator.protect(coordinator.routes());
    let member_app = member.protect(member.routes());
    let member_owner = member_dir.owner();
    let visitor = paired(&member_app, &member_owner, &[P::InteractiveView])
        .await
        .token
        .unwrap();
    let chat_only = paired(&member_app, &member_owner, &[P::ChatRead])
        .await
        .token
        .unwrap();
    let invite = value(
        call(
            &coordinator_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&coordinator_dir.owner()),
            json!({"role":"live"}),
            None,
        )
        .await,
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator_url = format!("http://{}", listener.local_addr().unwrap());
    let attempts = Arc::new(AtomicUsize::new(0));
    let app = coordinator_app.layer(middleware::from_fn({
        let attempts = attempts.clone();
        move |request: Request, next: Next| {
            let post =
                request.method() == Method::POST && request.uri().path() == peer_messages::PATH;
            let attempts = attempts.clone();
            async move {
                let response = next.run(request).await;
                if post
                    && response.status() == StatusCode::OK
                    && attempts.fetch_add(1, Ordering::AcqRel) == 0
                {
                    // The coordinator stored the batch, but the reply lost its receipt.
                    return StatusCode::OK.into_response();
                }
                response
            }
        }
    }));
    let http_shutdown = crate::Shutdown::new();
    let server = tokio::spawn({
        let shutdown = http_shutdown.clone();
        async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .unwrap()
        }
    });
    let response = call(
        &member_app,
        "POST",
        "/api/server-membership/connection",
        Some(&member_owner),
        json!({"coordinator_url":coordinator_url,"code":invite["code"],"name":"Live server"}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    crate::integration_tests::enable(&member_host, &["alpha"]).await;
    let instance = member_host.services.lock().unwrap().instances["alpha"].clone();
    let donation = json!({"type":"donation","donation":{"id":"journal-donation","channel_id":"channel",
        "display_name":"Viewer","amount_minor":4200,"currency":"EUR","message":"Thanks","occurred_at_ms":now()}});
    for _ in 0..2 {
        member_host
            .publish_from(&workspace.id, "alpha", &instance, donation.clone(), 1)
            .await
            .unwrap();
    }
    let mut effects = member_host.events.subscribe();
    for (channel, revision, amount) in [
        ("channel", 2, 5500),
        ("channel", 1, 5000),
        ("channel", 2, 5500),
        ("other-channel", 2, 8000),
    ] {
        let mut correction = donation.clone();
        correction["source_revision"] = json!(revision);
        correction["donation"]["amount_minor"] = json!(amount);
        correction["donation"]["channel_id"] = json!(channel);
        correction["donation"]["extension_id"] = json!("foreign-provider");
        member_host
            .publish_from(&workspace.id, "alpha", &instance, correction, 1)
            .await
            .unwrap();
    }
    let mut invalid = donation.clone();
    invalid["source_revision"] = json!(0);
    assert!(
        member_host
            .publish_from(&workspace.id, "alpha", &instance, invalid, 1)
            .await
            .is_err()
    );
    assert!(effects.try_recv().is_err());
    let live_donations = member_host.snapshot(0, 20).donations;
    let live_donations: Vec<_> = live_donations
        .iter()
        .filter(|donation| donation.id == "journal-donation")
        .collect();
    assert_eq!(live_donations.len(), 1);
    assert_eq!(live_donations[0].amount_minor, 4200);
    crate::integration_tests::execute(
        &member_host,
        ControlAction::SetInteraction {
            interaction: Interaction {
                id: "archive".into(),
                label: "Archive".into(),
                action: None,
                enabled: true,
            },
        },
    )
    .await;
    let trigger = ControlRequest {
        project_id: workspace.project_id.clone(),
        workspace_id: workspace.id.clone(),
        request_id: format!("{}:archive", now()),
        expected_revision: member_host.snapshot(0, 1).revision,
        action: ControlAction::TriggerInteraction {
            id: "acheflow:archive".into(),
        },
    };
    member_host.execute(trigger.clone()).await.unwrap();
    member_host.execute(trigger).await.unwrap();
    crate::integration_tests::execute(
        &member_host,
        ControlAction::CreatePoll {
            poll: PollRequest {
                question: "Choose an option".into(),
                options: vec!["First".into(), "Second".into()],
                channels: vec!["alpha:channel".into()],
                duration_seconds: 60,
            },
        },
    )
    .await;
    let active = crate::integration_tests::wait(&member_host, |snapshot| {
        snapshot
            .polls
            .iter()
            .any(|poll| poll.targets.iter().any(|target| target.state == "active"))
    })
    .await;
    let poll = &active.polls[0];
    let target = &poll.targets[0];
    for votes in [
        target.votes.as_slice(),
        target.votes.as_slice(),
        &[7, 8],
        &[7, 8],
    ] {
        let report = json!({"type":"poll","update":{
            "poll_id":poll.id,"channel_id":"channel","external_id":target.external_id,
            "state":"active","votes":votes,"error":null,
        }});
        member_host
            .publish_from(&workspace.id, "alpha", &instance, report, 1)
            .await
            .unwrap();
    }
    crate::integration_tests::execute(
        &member_host,
        ControlAction::ClosePoll {
            id: poll.id,
            cancel: false,
        },
    )
    .await;
    crate::integration_tests::wait(&member_host, |snapshot| snapshot.polls[0].closed).await;
    let late = json!({"type":"poll","update":{
        "poll_id":poll.id,"channel_id":"channel","external_id":target.external_id,
        "state":"active","votes":[99,99],"error":null,
    }});
    member_host
        .publish_from(&workspace.id, "alpha", &instance, late, 1)
        .await
        .unwrap();
    let mut coordinator_effects = coordinator_host.events.subscribe();
    server_membership::refresh(&member).await;
    let network = coordinator.server_id();
    let pending = member
        .registry
        .staged_project_events(&workspace.id, &workspace.project_id, &network)
        .unwrap();
    assert!(!pending.is_empty());
    project_events::flush(&member).await;
    assert_eq!(attempts.load(Ordering::Acquire), 1);
    let unacknowledged = member
        .registry
        .staged_project_events(&workspace.id, &workspace.project_id, &network)
        .unwrap();
    assert_eq!(unacknowledged.len(), pending.len());
    assert!(
        pending
            .iter()
            .zip(&unacknowledged)
            .all(|(before, after)| before.ticket == after.ticket)
    );
    project_events::flush(&member).await;
    assert_eq!(attempts.load(Ordering::Acquire), 2);
    assert!(
        member
            .registry
            .staged_project_events(&workspace.id, &workspace.project_id, &network)
            .unwrap()
            .is_empty()
    );
    let path = format!(
        "/api/project-events?workspace_id={}&project_id={}",
        workspace.id, workspace.project_id
    );
    assert_eq!(
        call(
            &member_app,
            "GET",
            &path,
            Some(&chat_only),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &member_app,
            "GET",
            "/api/project-events?workspace_id=other-project",
            Some(&visitor),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let page = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let response = call(&member_app, "GET", &path, Some(&visitor), json!(null), None).await;
            assert_eq!(response.status(), StatusCode::OK);
            let page: EventPage = serde_json::from_value(value(response).await).unwrap();
            if attempts.load(Ordering::Acquire) >= 2 && page.records.iter().any(|record| matches!(&record.input.event,
                ProjectEvent::Interaction { interaction_id, outcome: InteractionOutcome::Completed, .. } if interaction_id == "acheflow:archive"))
                && page.records.iter().any(|record| matches!(&record.input.event,
                    ProjectEvent::Poll { update } if update.state == "completed"))
            {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.unwrap();
    assert_eq!(page.records.iter().filter(|record| matches!(&record.input.event,
        ProjectEvent::Donation { donation } if donation.id == "journal-donation" && donation.amount_minor == 4200)).count(), 1);
    let interactions = page
        .records
        .iter()
        .filter_map(|record| match &record.input.event {
            ProjectEvent::InteractionRequested {
                event_id,
                interaction_id,
            } if interaction_id == "acheflow:archive" => Some((event_id, None)),
            ProjectEvent::Interaction {
                event_id,
                interaction_id,
                outcome,
            } if interaction_id == "acheflow:archive" => Some((event_id, Some(*outcome))),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [
        (request_id, None),
        (outcome_id, Some(InteractionOutcome::Completed)),
    ] = interactions.as_slice()
    else {
        panic!("expected exactly one interaction request followed by its result");
    };
    assert_eq!(request_id, outcome_id);
    let timeline = page
        .records
        .iter()
        .filter_map(|record| match &record.input.event {
            ProjectEvent::Poll { update } => Some((update.state.as_str(), update.votes.as_slice())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        timeline,
        [
            ("active", target.votes.as_slice()),
            ("active", &[7, 8]),
            ("completed", &[4, 4])
        ]
    );
    assert!(
        page.records
            .iter()
            .all(|record| record.server_id == member.server_id())
    );
    assert!(coordinator_effects.try_recv().is_err());
    let cursor = page.cursor;
    let peer = member.registry.upstream().unwrap().token;
    http_shutdown.cancel();
    server.await.unwrap();
    drop(coordinator);
    drop(coordinator_host);

    let (restarted_host, _) = crate::integration_tests::host(&[]);
    *restarted_host.runtime.workspace.write().unwrap() = Some(workspace.clone());
    let restarted = Access::open(coordinator_dir.path(), restarted_host.clone()).unwrap();
    let restored = restarted
        .registry
        .project_events(
            Some(&peer),
            Some(&workspace),
            EventQuery {
                project_id: Some(workspace.project_id.clone()),
                workspace_id: workspace.id.clone(),
                kind: Some(EventKind::Donation),
                after: None,
                before: None,
            },
        )
        .unwrap();
    assert_eq!(restored.cursor, cursor);
    assert_eq!(
        restored
            .records
            .iter()
            .filter(|record| matches!(&record.input.event,
        ProjectEvent::Donation { donation } if donation.id == "journal-donation"))
            .count(),
        1
    );
    let corrections: Vec<_> = restored
        .records
        .iter()
        .filter_map(|record| match &record.input.event {
            ProjectEvent::DonationCorrection {
                donation,
                source_revision,
            } => {
                assert_eq!(donation.id, "journal-donation");
                assert_eq!(donation.extension_id, "alpha");
                Some((
                    donation.channel_id.as_str(),
                    *source_revision,
                    donation.amount_minor,
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        corrections,
        [
            ("channel", 2, 5500),
            ("channel", 1, 5000),
            ("other-channel", 2, 8000)
        ]
    );
    assert!(restarted_host.snapshot(0, 20).donations.is_empty());
    let restored_poll = restarted
        .registry
        .project_events(
            Some(&peer),
            Some(&workspace),
            EventQuery {
                project_id: Some(workspace.project_id.clone()),
                workspace_id: workspace.id.clone(),
                kind: Some(EventKind::Poll),
                after: None,
                before: None,
            },
        )
        .unwrap();
    assert_eq!(restored_poll.records.len(), 3);
    assert!(matches!(&restored_poll.records.last().unwrap().input.event,
        ProjectEvent::Poll { update } if update.question == "Choose an option" && update.state == "completed" && update.votes == [4, 4]));
    assert!(restarted_host.snapshot(0, 20).polls.is_empty());
}

#[tokio::test]
async fn chat_collector_moves_between_real_provider_workers_without_duplicate_messages() {
    use acheflow_media_api::peer_messages::{CHAT_MESSAGE, PeerBatch};
    use acheflow_media_api::server_membership::{
        ChatCollectorRequest, ChatHistoryEvent, ChatHistoryPage, ServerConnection, SharedChatEvent,
        SharedChatItem, SharedChatPage, SharedChatPublish, SharedChatQuery,
    };
    use serde_json::json;
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::Duration,
    };
    const AFTER_HANDOFF: &str = "fresh-after-handoff";

    async fn wait_for(
        host: &crate::control::ControlHost,
        provider: &str,
        state: &str,
        timeout: Duration,
    ) {
        tokio::time::timeout(timeout, async {
            loop {
                let snapshot = host.snapshot(0, 20);
                if snapshot
                    .server_providers
                    .iter()
                    .any(|entry| entry.provider == provider && entry.state == state)
                    && (state != "running"
                        || snapshot
                            .chat
                            .entries
                            .iter()
                            .any(|entry| entry.message.platform == provider))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Expected {provider} in state {state}: {:?}",
                host.snapshot(0, 20).server_providers
            )
        });
    }

    async fn wait_for_message(host: &crate::control::ControlHost, message_id: &str) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if host.snapshot(0, 20).chat.entries.iter().any(|entry| {
                    entry.message.platform == "alpha" && entry.message.message_id == message_id
                }) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn assignment(access: &Access, workspace: &str) -> ChatCollectorRequest {
        let worker_id = access
            .host
            .client_execution
            .lock()
            .unwrap()
            .connections(workspace, now())
            .into_iter()
            .find(|status| {
                status
                    .connections
                    .iter()
                    .any(|connection| connection.provider == "alpha")
            })
            .unwrap()
            .client_id;
        let mut request = ChatCollectorRequest {
            provider: "alpha".into(),
            channel_id: "channel".into(),
            worker_id,
            generation: None,
        };
        request.generation = Some(
            access
                .claim_chat_collector(request.clone())
                .await
                .unwrap()
                .unwrap()
                .generation,
        );
        request
    }

    let coordinator_dir = Directory::new();
    let member_dir = Directory::new();
    let (coordinator_host, coordinator_workspace) = crate::providers::tests::fixture();
    let (member_host, mut member_workspace) = crate::providers::tests::fixture();
    member_workspace.id = coordinator_workspace.id.clone();
    *member_host.runtime.workspace.write().unwrap() = Some(member_workspace);
    coordinator_host
        .runtime
        .update_workspace(&coordinator_workspace.id, |workspace| {
            workspace
                .server_integrations
                .get_mut("beta")
                .unwrap()
                .enabled = false;
            Ok(())
        })
        .unwrap();
    let coordinator = Access::open(coordinator_dir.path(), coordinator_host.clone()).unwrap();
    let member = Access::open(member_dir.path(), member_host.clone()).unwrap();
    let coordinator_app = coordinator.protect(coordinator.routes());
    let member_app = member.protect(member.routes());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator_url = format!("http://{}", listener.local_addr().unwrap());
    let invite = value(
        call(
            &coordinator_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&coordinator_dir.owner()),
            json!({"role":"live"}),
            None,
        )
        .await,
    )
    .await;
    let disconnected = Arc::new(AtomicBool::new(true));
    let subscription_reads = Arc::new(AtomicUsize::new(0));
    let delivery_attempts = Arc::new(AtomicUsize::new(0));
    let app = coordinator_app.layer(middleware::from_fn({
        let disconnected = disconnected.clone();
        let subscription_reads = subscription_reads.clone();
        let delivery_attempts = delivery_attempts.clone();
        move |request: Request, next: Next| {
            let subscription = request.uri().path() == peer_subscriptions::PATH;
            let feed = request.uri().path() == "/api/server-membership/chat-feed" || subscription;
            let peer_post =
                request.method() == Method::POST && request.uri().path() == peer_messages::PATH;
            let disconnected = disconnected.load(Ordering::Acquire);
            let subscription_reads = subscription_reads.clone();
            let delivery_attempts = delivery_attempts.clone();
            async move {
                if feed && disconnected {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if peer_post {
                    let (parts, body) = request.into_parts();
                    let bytes = to_bytes(body, 512 * 1024).await.unwrap();
                    let batch: PeerBatch = serde_json::from_slice(&bytes).unwrap();
                    let response = next
                        .run(Request::from_parts(parts, Body::from(bytes)))
                        .await;
                    if response.status() == StatusCode::OK
                        && batch.messages.iter().any(|item| {
                            item.topic == CHAT_MESSAGE
                                && item.payload["event"]["message"]["message_id"] == AFTER_HANDOFF
                        })
                        && delivery_attempts.fetch_add(1, Ordering::AcqRel) == 0
                    {
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    return response;
                }
                let response = next.run(request).await;
                if subscription && response.status() == StatusCode::OK {
                    subscription_reads.fetch_add(1, Ordering::AcqRel);
                }
                response
            }
        }
    }));
    let http_shutdown = crate::Shutdown::new();
    let task = tokio::spawn({
        let http_shutdown = http_shutdown.clone();
        async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(http_shutdown.cancelled_owned())
                .await
                .unwrap();
        }
    });
    coordinator_host
        .providers
        .reconcile(&coordinator_host)
        .await;
    wait_for(
        &coordinator_host,
        "alpha",
        "running",
        Duration::from_secs(3),
    )
    .await;
    let first_message = coordinator_host
        .snapshot(0, 20)
        .chat
        .entries
        .into_iter()
        .find(|entry| entry.message.platform == "alpha")
        .unwrap()
        .message;
    let old_assignment = assignment(&coordinator, &coordinator_workspace.id).await;
    let connected = call(
        &member_app,
        "POST",
        "/api/server-membership/connection",
        Some(&member_dir.owner()),
        json!({"coordinator_url":coordinator_url,"code":invite["code"],"name":"Live server"}),
        None,
    )
    .await;
    assert_eq!(connected.status(), StatusCode::OK);
    let connected: ServerConnection = serde_json::from_value(value(connected).await).unwrap();
    assert_eq!(
        connected.roster.as_ref().unwrap().members[0].id,
        member.server_id()
    );
    let shutdown = crate::Shutdown::new();
    let coordinator_sync =
        tokio::spawn(coordinator.clone().sync_server_membership(shutdown.clone()));
    let member_sync = tokio::spawn(member.clone().sync_server_membership(shutdown.clone()));
    wait_for(
        &member_host,
        "alpha",
        "waiting_for_assignment",
        Duration::from_secs(3),
    )
    .await;
    // Independent providers do not contend for this channel assignment.
    wait_for(&member_host, "beta", "running", Duration::from_secs(4)).await;
    assert!(
        !member_host
            .snapshot(0, 20)
            .chat
            .entries
            .iter()
            .any(|entry| entry.message.platform == "alpha")
    );
    disconnected.store(false, Ordering::Release);
    wait_for_message(&member_host, &first_message.message_id).await;
    assert!(subscription_reads.load(Ordering::Acquire) > 0);
    {
        use acheflow_media_api::visual::{ChatSource, SourceKind};
        let mut local = member_host
            .runtime
            .workspace
            .read()
            .unwrap()
            .clone()
            .unwrap();
        local.add_source();
        let source = local.sources.last_mut().unwrap();
        source.kind = SourceKind::Chat(ChatSource {
            channels: vec!["alpha:channel".into()],
            ..Default::default()
        });
        let id = source.id;
        let documents = member_host
            .services
            .lock()
            .unwrap()
            .visual_documents(&local, first_message.occurred_at_ms + 500);
        let messages = &documents[&id].nodes[0].children;
        assert_eq!(messages.len(), 1);
        assert!(
            messages[0]
                .children
                .iter()
                .any(|node| node.text == first_message.text)
        );
        use acheflow_media_api::workspace::{Orientation, Resolution};
        let size = Resolution {
            width: 640,
            height: 360,
        };
        local.horizontal.base = size.clone();
        let scene = local.add_scene(Orientation::Horizontal);
        local.add_layer(scene, id);
        let mut frame = acheflow_composition::gpu::SceneFrame {
            scene: local.scenes.into_iter().find(|s| s.id == scene).unwrap(),
            size: size.clone(),
            inputs: Default::default(),
            source_documents: documents,
            epoch_ms: first_message.occurred_at_ms,
            time: 0.5,
        };
        if let Ok(mut renderer) = acheflow_composition::headless::Headless::new(size) {
            let visible = renderer.render(&frame).unwrap();
            frame.source_documents.get_mut(&id).unwrap().nodes[0]
                .children
                .clear();
            frame.time = 0.6;
            let empty = renderer.render(&frame).unwrap();
            assert!(visible.as_raw() != empty.as_raw());
            eprintln!("Remote chat changed the rendered scene");
        }
    }

    let request = ChatCollectorRequest {
        provider: "alpha".into(),
        channel_id: "channel".into(),
        worker_id: format!("server-{}", "cc".repeat(16)),
        generation: None,
    };
    assert!(
        member
            .claim_chat_collector(request)
            .await
            .unwrap()
            .is_none()
    );
    coordinator_host
        .runtime
        .update_workspace(&coordinator_workspace.id, |workspace| {
            workspace
                .server_integrations
                .get_mut("alpha")
                .unwrap()
                .enabled = false;
            Ok(())
        })
        .unwrap();
    coordinator_host
        .providers
        .reconcile(&coordinator_host)
        .await;
    assert!(
        !coordinator_host
            .snapshot(0, 20)
            .channels
            .iter()
            .any(|channel| channel.extension_id == "alpha")
    );
    wait_for(&member_host, "alpha", "running", Duration::from_secs(16)).await;
    let new_assignment = assignment(&member, &coordinator_workspace.id).await;
    assert_ne!(old_assignment.generation, new_assignment.generation);
    let stale = coordinator.registry.publish_shared_chat(
        None,
        Some(&coordinator_workspace.id),
        SharedChatPublish {
            workspace_id: coordinator_workspace.id.clone(),
            assignment: old_assignment,
            items: vec![SharedChatItem {
                id: "late-item".into(),
                occurred_at_ms: None,
                event: SharedChatEvent::Message {
                    message: first_message.clone(),
                },
            }],
        },
    );
    assert_eq!(stale.unwrap_err().status(), 409);

    member.share_chat(
        &coordinator_workspace.id,
        &new_assignment,
        SharedChatEvent::Message {
            message: first_message.clone(),
        },
    );
    let mut next_message = first_message.clone();
    next_message.message_id = AFTER_HANDOFF.into();
    // Escaping quotes in the wire format takes the event over 16 KiB.
    next_message.text = "\"".repeat(8192);
    member.share_chat(
        &coordinator_workspace.id,
        &new_assignment,
        SharedChatEvent::Message {
            message: next_message.clone(),
        },
    );
    wait_for_message(&coordinator_host, &next_message.message_id).await;
    wait_for_message(&member_host, &next_message.message_id).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while delivery_attempts.load(Ordering::Acquire) < 2 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let token = member.registry.upstream().unwrap().token;
    let endpoint = format!("{coordinator_url}/api/server-membership/chat-feed");
    let query = SharedChatQuery {
        workspace_id: coordinator_workspace.id.clone(),
        epoch: None,
        after: 0,
    };
    let client = acheflow_client::access::client().unwrap();
    let read_journal = async |mut query: SharedChatQuery| {
        let mut journal = Vec::new();
        loop {
            let page = client
                .get(&endpoint)
                .query(&query)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<SharedChatPage>()
                .await
                .unwrap();
            assert!(!page.gap);
            let Some(last) = page.records.last() else {
                break;
            };
            query.after = last.cursor;
            query.epoch = Some(page.epoch);
            journal.extend(page.records);
        }
        (query, journal)
    };
    let (query, journal) = read_journal(query).await;
    for msg in [&first_message, &next_message] {
        assert_eq!(journal.iter().filter(|record| matches!(&record.event,
            SharedChatEvent::Message { message } if message.platform == msg.platform && message.channel_id == msg.channel_id && message.message_id == msg.message_id)).count(), 1);
        for host in [&coordinator_host, &member_host] {
            assert_eq!(
                host.snapshot(0, 20)
                    .chat
                    .entries
                    .iter()
                    .filter(|entry| entry.message.platform == msg.platform
                        && entry.message.channel_id == msg.channel_id
                        && entry.message.message_id == msg.message_id)
                    .count(),
                1
            );
        }
    }

    let previous_epoch = query.epoch.clone().unwrap();
    let wrong_workspace = SharedChatQuery {
        workspace_id: "other-project".into(),
        epoch: query.epoch.clone(),
        after: query.after,
    };
    let response = client
        .get(&endpoint)
        .query(&wrong_workspace)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    member.share_chat(
        &coordinator_workspace.id,
        &new_assignment,
        SharedChatEvent::Delete {
            message_id: next_message.message_id.clone(),
        },
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if [&coordinator_host, &member_host].iter().all(|host| {
                host.snapshot(0, 20).chat.entries.iter().any(|entry| {
                    entry.message.message_id == next_message.message_id && entry.deleted
                })
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    member.share_chat(
        &coordinator_workspace.id,
        &new_assignment,
        SharedChatEvent::Clear {},
    );
    let mut after_clear = first_message.clone();
    after_clear.message_id = "fresh-after-channel-clear".into();
    member.share_chat(
        &coordinator_workspace.id,
        &new_assignment,
        SharedChatEvent::Message {
            message: after_clear.clone(),
        },
    );
    for host in [&coordinator_host, &member_host] {
        wait_for_message(host, &after_clear.message_id).await;
        let messages = host.snapshot(0, 20).chat.entries;
        assert!(
            messages
                .iter()
                .any(|entry| entry.message.platform == "alpha"
                    && entry.message.message_id == first_message.message_id
                    && entry.deleted)
        );
        assert!(
            messages
                .iter()
                .any(|entry| entry.message.platform == "alpha"
                    && entry.message.message_id == after_clear.message_id
                    && !entry.deleted)
        );
    }

    let history_path = format!(
        "/api/project-chat-history?workspace_id={}",
        coordinator_workspace.id
    );
    let member_owner = member_dir.owner();
    let chat_reader = paired(&member_app, &member_owner, &[P::ChatRead]).await;
    let interactive_reader = paired(&member_app, &member_owner, &[P::InteractiveView]).await;
    assert_eq!(
        call(
            &member_app,
            "GET",
            &history_path,
            interactive_reader.token.as_deref(),
            json!(null),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let reply = call(
        &member_app,
        "GET",
        &history_path,
        chat_reader.token.as_deref(),
        json!(null),
        None,
    )
    .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let history: ChatHistoryPage = serde_json::from_value(value(reply).await).unwrap();
    for msg in [&first_message, &next_message] {
        let position = journal
            .iter()
            .find(|row| {
                matches!(&row.event,
                    SharedChatEvent::Message { message } if message.message_id == msg.message_id
                )
            })
            .unwrap()
            .cursor;
        assert!(history.records.iter().any(
            |row| row.cursor == position && matches!(row.event, ChatHistoryEvent::Redacted {})
        ));
    }
    // Both guests keep ticking. Match this channel's events by journal
    // cursor, even when other messages arrive before the history request.
    assert!(!history.gap);
    assert!(
        history
            .records
            .windows(2)
            .all(|pair| pair[0].cursor > pair[1].cursor)
    );
    let (_, updates) = read_journal(query).await;
    let mut observed = Vec::new();
    for record in updates.iter().filter(|row| {
        row.provider == new_assignment.provider && row.channel_id == new_assignment.channel_id
    }) {
        let row = || {
            let row = history
                .records
                .iter()
                .find(|row| row.cursor == record.cursor)
                .expect("missing history cursor");
            assert_eq!(row.provider, record.provider);
            assert_eq!(row.channel_id, record.channel_id);
            &row.event
        };
        match &record.event {
            SharedChatEvent::Delete { message_id } if message_id == &next_message.message_id => {
                let event = row();
                assert!(
                    matches!(event, ChatHistoryEvent::Delete { message_id } if message_id == &next_message.message_id)
                );
                observed.push(event);
            }
            SharedChatEvent::Clear {} => {
                let event = row();
                assert!(matches!(event, ChatHistoryEvent::Clear {}));
                observed.push(event);
            }
            SharedChatEvent::Message { message }
                if message.message_id == after_clear.message_id =>
            {
                let event = row();
                assert!(
                    matches!(event, ChatHistoryEvent::Message { display_name, text }
                    if display_name == &after_clear.display_name && text == &after_clear.text)
                );
                observed.push(event);
            }
            _ => {}
        }
    }
    assert!(
        matches!(
            observed.as_slice(),
            [
                ChatHistoryEvent::Delete { .. },
                ChatHistoryEvent::Clear {},
                ChatHistoryEvent::Message { .. }
            ]
        ),
        "{observed:?}"
    );

    shutdown.cancel();
    coordinator_sync.await.unwrap();
    member_sync.await.unwrap();
    member_host.providers.suspend(&member_host).await;
    coordinator_host.providers.suspend(&coordinator_host).await;
    http_shutdown.cancel();
    task.await.unwrap();
    drop(coordinator);
    drop(coordinator_host);

    let (restarted_host, _) = crate::providers::tests::fixture();
    *restarted_host.runtime.workspace.write().unwrap() = Some(coordinator_workspace.clone());
    let restarted = Access::open(coordinator_dir.path(), restarted_host.clone()).unwrap();
    let restored = restarted
        .registry
        .shared_chat_page(
            Some(&token),
            Some(&coordinator_workspace.id),
            SharedChatQuery {
                workspace_id: coordinator_workspace.id.clone(),
                epoch: Some(previous_epoch.clone()),
                after: 0,
            },
        )
        .unwrap();
    assert_eq!(restored.epoch, previous_epoch);
    let shutdown = crate::Shutdown::new();
    let restored_sync = tokio::spawn(restarted.sync_server_membership(shutdown.clone()));
    wait_for_message(&restarted_host, &after_clear.message_id).await;
    let history = restarted_host.snapshot(0, 20).chat.entries;
    assert!(history.iter().any(|entry| entry.message.platform == "alpha"
        && entry.message.message_id == first_message.message_id
        && entry.deleted));
    assert!(history.iter().any(|entry| entry.message.platform == "alpha"
        && entry.message.message_id == after_clear.message_id
        && !entry.deleted));
    shutdown.cancel();
    restored_sync.await.unwrap();
}

#[tokio::test]
async fn anchor_replica_tracks_revocations_and_survives_restart_without_serving_as_authority() {
    use crate::access::registry::server_membership::directory_replica::DirectoryReplica;
    use acheflow_media_api::server_membership::{
        ServerConnection, ServerJoinRequest, ServerRole, SetWorkspaceVoters,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (_directory, coordinator, coordinator_app, owner) = fixture();
    let (anchor_dir, anchor, anchor_app, anchor_owner) = fixture();
    let admin = coordinator.registry.authenticate(&owner, now()).unwrap();
    let anchor_admin = anchor.registry.authenticate(&anchor_owner, now()).unwrap();
    let anchor_id = anchor.server_id();
    let member_id = "af".repeat(16);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let link = anchor
        .registry
        .prepare_upstream(&anchor_admin, url, now())
        .unwrap();

    let join = |id: String, preferred: Option<&str>| {
        let invitation = coordinator
            .registry
            .invite_server(&admin, ServerRole::Live, now())
            .unwrap();
        coordinator
            .registry
            .join_server(
                ServerJoinRequest {
                    code: invitation.code,
                    server_id: id,
                    name: "Fixture server".into(),
                },
                preferred,
                now(),
            )
            .unwrap()
    };
    join(anchor_id.clone(), Some(&link.token));
    let member = join(member_id.clone(), None);
    coordinator
        .registry
        .set_server_anchor(&admin, &anchor_id, Some("https://anchor.invalid"), now())
        .unwrap();

    let path = server_membership::DIRECTORY_REPLICA_PATH;
    for (token, status) in [
        (owner.as_str(), StatusCode::UNAUTHORIZED),
        (member.token.as_str(), StatusCode::FORBIDDEN),
    ] {
        assert_eq!(
            call(
                &coordinator_app,
                "GET",
                path,
                Some(token),
                json!(null),
                None
            )
            .await
            .status(),
            status
        );
    }
    let replica_offline = Arc::new(AtomicBool::new(false));
    let transport = coordinator_app.layer(middleware::from_fn({
        let replica_offline = replica_offline.clone();
        move |request: Request, next: Next| {
            let blocked = replica_offline.load(Ordering::Acquire) && request.uri().path() == path;
            async move {
                if blocked {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    next.run(request).await
                }
            }
        }
    }));
    let task = tokio::spawn(async move { axum::serve(listener, transport).await.unwrap() });

    let status_path = "/api/server-membership/connection";
    let status = async |app: &Router| {
        let response = call(
            app,
            "GET",
            status_path,
            Some(&anchor_owner),
            json!(null),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = value(response).await;
        assert!(body["directory_replica"].get("credentials").is_none());
        serde_json::from_value::<ServerConnection>(body).unwrap()
    };
    server_membership::refresh(&anchor).await;
    server_membership::refresh(&anchor).await;
    let original = status(&anchor_app).await;
    assert!(original.directory_replica.as_ref().unwrap().caught_up);
    assert!(
        original
            .roster
            .as_ref()
            .unwrap()
            .quorum_keys
            .contains_key(&anchor_id)
    );
    let previous = value(
        call(
            &coordinator.protect(coordinator.routes()),
            "GET",
            path,
            Some(&link.token),
            json!(null),
            None,
        )
        .await,
    )
    .await;
    assert!(previous["credentials"][&member_id].is_string());
    assert!(!previous.to_string().contains(&member.token));
    assert!(!previous.to_string().contains(&link.token));
    assert!(!previous.to_string().contains(&owner));

    let mut conflicting = previous.clone();
    conflicting["credentials"][&member_id] = json!("01".repeat(32));
    let conflicting: DirectoryReplica = serde_json::from_value(conflicting).unwrap();
    assert!(
        anchor
            .registry
            .accept_directory_replica(&link.token, conflicting)
            .is_err()
    );

    let workspace_id = coordinator.host.runtime.saved_project().summary.unwrap().id;
    coordinator
        .registry
        .set_workspace_voters(
            &admin,
            &workspace_id,
            Some(&workspace_id),
            SetWorkspaceVoters {
                expected_revision: 0,
                server_ids: vec![coordinator.server_id()],
            },
            now(),
        )
        .unwrap();
    server_membership::refresh(&anchor).await;
    let with_voters = status(&anchor_app).await;
    assert_eq!(with_voters.directory_replica, original.directory_replica);
    let saved = || {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(anchor_dir.path()).unwrap())
            .unwrap()
    };
    assert_eq!(
        saved()["server_membership"]["upstream"]["directory_replica"]["workspace_voters"]
            [&workspace_id]["revision"],
        1
    );

    coordinator
        .registry
        .revoke_server(&admin, &member_id, now())
        .unwrap();
    replica_offline.store(true, Ordering::Release);
    server_membership::refresh(&anchor).await;
    let stale = status(&anchor_app).await.directory_replica.unwrap();
    assert!(!stale.caught_up);
    assert_eq!(stale.roster_revision, original.roster.unwrap().revision);

    drop(anchor_app);
    drop(anchor);
    let (host, _) = crate::control::tests::host();
    let restarted = Access::open(anchor_dir.path(), host).unwrap();
    let restarted_app = restarted.protect(restarted.routes());
    assert_eq!(status(&restarted_app).await.directory_replica, Some(stale));

    replica_offline.store(false, Ordering::Release);
    server_membership::refresh(&restarted).await;
    let current = status(&restarted_app).await;
    let replica = current.directory_replica.unwrap();
    assert!(replica.caught_up);
    assert_eq!(replica.roster_revision, current.roster.unwrap().revision);
    assert!(
        saved()["server_membership"]["upstream"]["directory_replica"]["credentials"]
            .get(&member_id)
            .is_none()
    );
    let previous: DirectoryReplica = serde_json::from_value(previous).unwrap();
    assert!(
        restarted
            .registry
            .accept_directory_replica(&link.token, previous)
            .is_err()
    );
    assert_eq!(
        call(
            &restarted_app,
            "POST",
            "/api/server-membership/invitations",
            Some(&anchor_owner),
            json!({"role":"live"}),
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT,
    );

    coordinator
        .registry
        .set_server_anchor(&admin, &anchor_id, None, now())
        .unwrap();
    server_membership::refresh(&restarted).await;
    assert!(status(&restarted_app).await.directory_replica.is_none());
    assert!(
        saved()["server_membership"]["upstream"]
            .get("directory_replica")
            .is_none()
    );
    task.abort();
}

#[tokio::test]
async fn server_membership_recovers_lost_join_reply_and_syncs_independent_servers() {
    use acheflow_media_api::server_membership::{
        ServerConnection, ServerConnectionState as State, ServerRole,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::TcpListener;

    let (_coordinator_dir, coordinator, coordinator_app, coordinator_owner) = fixture();
    let (peer_dir, peer, peer_app, peer_owner) = fixture();
    let admin_invitation = value(
        call(
            &coordinator_app,
            "POST",
            "/api/access/invitations",
            Some(&coordinator_owner),
            json!({"permissions":[P::AccessManage]}),
            None,
        )
        .await,
    )
    .await;
    let local_project = acheflow_media_api::workspace::Workspace {
        name: "Local live project".into(),
        ..Default::default()
    };
    let mut shared_project = acheflow_media_api::workspace::Workspace {
        name: "Coordinator project".into(),
        callback_proxy_url: "https://private-workspace-fixture.example".into(),
        ..Default::default()
    };
    for (app, owner, workspace, access) in [
        (&peer_app, &peer_owner, &local_project, &peer),
        (
            &coordinator_app,
            &coordinator_owner,
            &shared_project,
            &coordinator,
        ),
    ] {
        let response = call(
            app,
            "POST",
            "/api/workspace/import",
            Some(owner),
            json!({"expected_revision":0, "expected_project":access.host.runtime.saved_state().1.as_ref().map(|w| w.target()), "workspace":workspace}),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let peer_id = peer.server_id();
    let coordinator_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator_url = format!("http://{}", coordinator_listener.local_addr().unwrap());
    let peer_url = format!("http://{}", peer_listener.local_addr().unwrap());
    let unavailable = Arc::new(AtomicBool::new(false));
    let lose_join_reply = Arc::new(AtomicBool::new(true));
    let legacy_discovery = Arc::new(AtomicBool::new(true));
    let mismatch = Arc::new(AtomicBool::new(true));
    let coordinator_task = tokio::spawn({
        let unavailable = unavailable.clone();
        let lose_join_reply = lose_join_reply.clone();
        let legacy_discovery = legacy_discovery.clone();
        let mismatch = mismatch.clone();
        let app =
            coordinator_app.layer(middleware::from_fn(move |request: Request, next: Next| {
                let down = unavailable.load(Ordering::Acquire);
                let join = request.uri().path() == "/api/server-membership/join";
                let omit_version = mismatch.load(Ordering::Acquire);
                let old = legacy_discovery.load(Ordering::Acquire)
                    && request.uri().path() == server_membership::DISCOVERY_PATH;
                let lose_join_reply = lose_join_reply.clone();
                async move {
                    if down {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if old {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    let mut response = next.run(request).await;
                    if omit_version {
                        response
                            .headers_mut()
                            .remove(server_membership::VERSION_HEADER);
                    }
                    if join && lose_join_reply.swap(false, Ordering::AcqRel) {
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    response
                }
            }));
        async move { axum::serve(coordinator_listener, app).await.unwrap() }
    });
    let peer_task = tokio::spawn(async move {
        axum::serve(peer_listener, peer_app).await.unwrap();
    });
    let client = acheflow_client::access::client().unwrap();
    let invitation_url = format!("{coordinator_url}/api/server-membership/invitations");
    let members_url = format!("{coordinator_url}/api/server-membership/members/{peer_id}");
    let connection_url = format!("{peer_url}/api/server-membership/connection");

    let invitation = client
        .post(&invitation_url)
        .bearer_auth(&coordinator_owner)
        .header("x-acheflow-request", "1")
        .json(&json!({"role":"live"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<acheflow_media_api::access::Invitation>()
        .await
        .unwrap();
    let response = client
        .post(&connection_url)
        .bearer_auth(&peer_owner)
        .header("x-acheflow-request", "1")
        .json(&json!({
            "coordinator_url": &coordinator_url, "code": invitation.code, "name": "Live server",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
    assert!(peer.registry.upstream().is_none());
    assert!(lose_join_reply.load(Ordering::Acquire));
    mismatch.store(false, Ordering::Release);
    let response = client
        .post(&connection_url)
        .bearer_auth(&peer_owner)
        .header("x-acheflow-request", "1")
        .json(&json!({
            "coordinator_url": &coordinator_url, "code": invitation.code, "name": "Live server",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let status = || async {
        client
            .get(&connection_url)
            .bearer_auth(&peer_owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<ServerConnection>()
            .await
            .unwrap()
    };
    assert_eq!(status().await.state, State::Pending);
    let persisted = peer.registry.upstream().unwrap();
    assert!(persisted.roster.is_none());
    assert!(
        !std::fs::read_to_string(peer_dir.path())
            .unwrap()
            .contains(&invitation.code)
    );

    super::server_membership::refresh(&peer).await;
    let legacy = status().await;
    assert_eq!(legacy.state, State::Connected);
    assert_eq!(legacy.roster.as_ref().unwrap().revision, 1);
    assert!(legacy.roster.as_ref().unwrap().quorum_keys.is_empty());
    assert_eq!(legacy.message_support.len(), 1);
    assert_eq!(legacy.message_support[0].server_id, peer_id);
    mismatch.store(true, Ordering::Release);
    super::server_membership::refresh(&peer).await;
    assert_eq!(status().await.state, State::Incompatible);
    mismatch.store(false, Ordering::Release);
    legacy_discovery.store(false, Ordering::Release);
    super::server_membership::refresh(&peer).await;
    let initial = status().await;
    assert_eq!(initial.state, State::Connected);
    assert!(initial.message_support.iter().any(|entry| {
        entry.server_id == initial.roster.as_ref().unwrap().coordinator_id
            && entry
                .support
                .topics
                .iter()
                .any(|topic| topic == "chat.message")
    }));
    let original_roster = initial.roster.unwrap();
    assert_eq!(original_roster.revision, 2);
    assert_eq!(original_roster.members[0].id, peer_id);
    assert!(original_roster.quorum_keys.contains_key(&peer_id));
    let response = client
        .post(format!("{coordinator_url}/api/access/pair"))
        .header("x-acheflow-request", "1")
        .header("x-acheflow-client", "bearer")
        .json(&json!({"code":admin_invitation["code"],"name":"Coordinator admin"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let paired = response.json::<PairResponse>().await.unwrap();
    assert_eq!(paired.session.server_id, original_roster.coordinator_id);
    let remote_admin = paired.token.unwrap();
    let original_project = initial.coordinator_project.unwrap();
    assert_eq!(original_project.revision, 1);
    assert_eq!(
        original_project.summary.as_ref().unwrap().id,
        shared_project.id
    );
    assert_eq!(
        initial.local_project.unwrap().summary.unwrap().id,
        local_project.id
    );

    let wire = client
        .get(format!(
            "{coordinator_url}/api/server-membership/peer-roster"
        ))
        .header(
            server_membership::VERSION_HEADER,
            server_membership::VERSION,
        )
        .bearer_auth(&persisted.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!wire.contains("private-workspace-fixture"));
    shared_project.name = "Revised coordinator project".into();
    let workspace_url = format!("{coordinator_url}/api/workspace/import");
    client
        .post(&workspace_url)
        .bearer_auth(&coordinator_owner)
        .header("x-acheflow-request", "1")
        .json(&json!({"expected_revision":1,"expected_project":shared_project.target(),"workspace":shared_project}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    super::server_membership::refresh(&peer).await;
    let refreshed = status().await;
    assert_eq!(refreshed.roster, Some(original_roster.clone()));
    assert_eq!(refreshed.local_project.unwrap().revision, 1);
    let revised = refreshed.coordinator_project.unwrap();
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.summary.unwrap().name, shared_project.name);

    for unauthorized in [&peer_owner, &persisted.token] {
        let response = client
            .put(&members_url)
            .bearer_auth(unauthorized)
            .header("x-acheflow-request", "1")
            .json(&ServerRole::Relay)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    client
        .put(&members_url)
        .bearer_auth(&remote_admin)
        .header("x-acheflow-request", "1")
        .json(&ServerRole::Relay)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    unavailable.store(true, Ordering::Release);
    super::server_membership::refresh(&peer).await;
    let offline = status().await;
    assert_eq!(offline.state, State::Unreachable);
    assert_eq!(offline.roster, Some(original_roster.clone()));
    assert_eq!(offline.coordinator_project.unwrap().revision, 2);

    unavailable.store(false, Ordering::Release);
    super::server_membership::refresh(&peer).await;
    let caught_up = status().await;
    assert_eq!(caught_up.state, State::Connected);
    let roster = caught_up.roster.unwrap();
    assert_eq!(roster.revision, original_roster.revision + 1);
    assert_eq!(roster.members[0].role, ServerRole::Relay);
    assert!(
        peer.registry
            .accept_upstream_roster(original_roster)
            .is_err()
    );

    let coordinator_anchor = format!(
        "{coordinator_url}/api/server-membership/anchors/{}",
        roster.coordinator_id
    );
    let peer_anchor = format!("{coordinator_url}/api/server-membership/anchors/{peer_id}");
    for (endpoint, address) in [
        (&coordinator_anchor, &coordinator_url),
        (&peer_anchor, &peer_url),
    ] {
        client
            .put(endpoint)
            .bearer_auth(&remote_admin)
            .header("x-acheflow-request", "1")
            .json(&json!({"state":"enabled","url":address}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    super::server_membership::refresh(&peer).await;
    let anchored = status().await.roster.unwrap();
    assert_eq!(anchored.anchors.len(), 2);
    assert_eq!(anchored.anchors[&anchored.coordinator_id], coordinator_url);
    assert_eq!(anchored.anchors[&peer_id], peer_url);
    client
        .put(&coordinator_anchor)
        .bearer_auth(&remote_admin)
        .header("x-acheflow-request", "1")
        .json(&json!({"state":"disabled"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    super::server_membership::refresh(&peer).await;
    let anchored = status().await.roster.unwrap();
    assert_eq!(anchored.anchors.len(), 1);
    assert_eq!(anchored.anchors[&peer_id], peer_url);

    client
        .delete(&members_url)
        .bearer_auth(&remote_admin)
        .header("x-acheflow-request", "1")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    super::server_membership::refresh(&peer).await;
    let revoked = status().await;
    assert_eq!(revoked.state, State::Revoked);
    assert!(revoked.roster.is_none());
    assert!(revoked.coordinator_project.is_none());
    assert!(peer.registry.accept_upstream_roster(roster).is_err());
    peer_task.abort();
    coordinator_task.abort();
}

#[tokio::test]
async fn server_membership_is_scoped_versioned_and_revocable() {
    use acheflow_media_api::server_membership::{ServerJoinResponse, ServerRole, ServerRoster};
    use serde_json::json;

    let (_directory, _access, app, owner) = fixture();
    let viewer = paired(&app, &owner, &[P::StudioView]).await.token.unwrap();
    let invitations = "/api/server-membership/invitations";
    let join = "/api/server-membership/join";
    let peer_roster = "/api/server-membership/peer-roster";
    let registry = "/api/server-membership/roster";
    let role = json!({"role":"live"});
    let empty = json!(null);
    assert_eq!(
        call(&app, "POST", invitations, Some(&viewer), role.clone(), None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let invite = call(&app, "POST", invitations, Some(&owner), role.clone(), None).await;
    assert_eq!(invite.status(), StatusCode::OK);
    let invite = value(invite).await;
    let code = invite["code"].as_str().unwrap();
    let id = "11".repeat(16);
    let join_request = json!({"code":code,"server_id":id,"name":"Live server"});
    for version in [None, Some("1"), Some("999")] {
        let mut request = HttpRequest::builder()
            .method("POST")
            .uri(join)
            .header("host", "studio.example")
            .header("content-type", "application/json")
            .header("x-acheflow-request", "1");
        if let Some(version) = version {
            request = request.header(server_membership::VERSION_HEADER, version);
        }
        let rejected = app
            .clone()
            .oneshot(request.body(Body::from(join_request.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::UPGRADE_REQUIRED);
    }
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/access/pair",
            None,
            json!({"code":code,"name":"Device"}),
            None,
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let device_invite = value(
        call(
            &app,
            "POST",
            "/api/access/invitations",
            Some(&owner),
            json!({"permissions":[P::StudioView]}),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(
        call(
            &app,
            "POST",
            join,
            None,
            json!({"code":device_invite["code"],"server_id":id,"name":"Peer"}),
            None,
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = call(&app, "POST", join, None, join_request.clone(), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let peer: ServerJoinResponse = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(peer.roster.revision, 1);
    assert_eq!(peer.roster.members[0].role, ServerRole::Live);
    assert_eq!(
        call(&app, "POST", join, None, join_request, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for (path, token) in [
        (registry, peer.token.as_str()),
        (peer_roster, viewer.as_str()),
        ("/api/access/session", peer.token.as_str()),
    ] {
        assert_eq!(
            call(&app, "GET", path, Some(token), empty.clone(), None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let can_read_and_manage = [
        (None, StatusCode::UNAUTHORIZED),
        (Some(peer.token.as_str()), StatusCode::UNAUTHORIZED),
        (Some(viewer.as_str()), StatusCode::FORBIDDEN),
    ];
    for (token, status) in can_read_and_manage {
        assert_eq!(
            call(&app, "GET", registry, token, empty.clone(), None)
                .await
                .status(),
            status,
        );
        assert_eq!(
            call(
                &app,
                "PUT",
                server_membership::DIRECTORY_VOTERS_PATH,
                token,
                json!({"expected_revision":0,"server_ids":[id]}),
                None,
            )
            .await
            .status(),
            status,
        );
    }

    let second_invite =
        value(call(&app, "POST", invitations, Some(&owner), role, None).await).await;
    let second: ServerJoinResponse = serde_json::from_value(value(call(
        &app, "POST", join, None,
        json!({"code":second_invite["code"],"server_id":"22".repeat(16),"name":"Second server"}), None,
    ).await).await).unwrap();
    let from_first: ServerRoster = serde_json::from_value(
        value(
            call(
                &app,
                "GET",
                peer_roster,
                Some(&peer.token),
                empty.clone(),
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert_eq!(from_first, second.roster);
    assert_eq!(from_first.revision, 2);

    let member = format!("/api/server-membership/members/{id}");
    for (token, status) in [
        (viewer.as_str(), StatusCode::FORBIDDEN),
        (owner.as_str(), StatusCode::NO_CONTENT),
        (owner.as_str(), StatusCode::NO_CONTENT),
    ] {
        assert_eq!(
            call(&app, "DELETE", &member, Some(token), empty.clone(), None)
                .await
                .status(),
            status
        );
    }
    assert_eq!(
        call(
            &app,
            "GET",
            peer_roster,
            Some(&peer.token),
            empty.clone(),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let roster: ServerRoster = serde_json::from_value(
        value(call(&app, "GET", peer_roster, Some(&second.token), empty, None).await).await,
    )
    .unwrap();
    assert_eq!(roster.revision, 3);
    assert_eq!(roster.members.len(), 1);
}

pub(super) async fn paired(app: &Router, owner: &str, permissions: &[P]) -> PairResponse {
    let invitation = value(
        call(
            app,
            "POST",
            "/api/access/invitations",
            Some(owner),
            serde_json::json!({"permissions":permissions}),
            None,
        )
        .await,
    )
    .await;
    let response = call(
        app,
        "POST",
        "/api/access/pair",
        None,
        serde_json::json!({"code":invitation["code"],"name":"Phone fixture"}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_value(value(response).await).unwrap()
}

#[tokio::test]
async fn audio_monitor_authorizes_pcm_and_ends_an_open_stream_after_revocation() {
    use futures_util::StreamExt;
    let (_directory, access, app, owner) = fixture();
    let mut workspace = acheflow_media_api::workspace::Workspace::default();
    workspace.add_source();
    let source_id = workspace.sources[0].id;
    let endpoint = format!(
        "/api/live/monitor/source/{source_id}/0?workspace={}",
        workspace.id
    );
    let runtime = &access.host.runtime;
    runtime.install(workspace, true).await.unwrap();
    let input = runtime.inputs.lock().unwrap()[&source_id].clone();
    let track = Arc::new(crate::audio_input::AudioTrack::new(0, "PCM"));
    input.audio_tracks.lock().unwrap().insert(0, track.clone());

    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let status = call(
        &app,
        "GET",
        &endpoint,
        viewer.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await
    .status();
    assert_eq!(status, StatusCode::FORBIDDEN);
    for permissions in [
        [P::StudioView, P::MediaManage],
        [P::AudioMonitor, P::MediaManage],
    ] {
        let device = paired(&app, &owner, &permissions).await;
        assert_eq!(
            call(
                &app,
                "GET",
                &endpoint,
                device.token.as_deref(),
                serde_json::Value::Null,
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
    let listener = paired(&app, &owner, &P::AUDIO_MONITORING).await;
    let response = call(
        &app,
        "GET",
        &endpoint,
        listener.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let mut body = response.into_body().into_data_stream();
    track.publish(&input, 0, Arc::new(vec![0x1357, -2]));
    let chunk = tokio::time::timeout(std::time::Duration::from_secs(1), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(&chunk[..], &[0x57, 0x13, 0xfe, 0xff]);

    let admin = access.registry.authenticate(&owner, now()).unwrap();
    let mut member =
        access.registry.directory(&admin, now()).unwrap().users[&listener.session.user.id].clone();
    member
        .projects
        .get_mut(&admin.project_id)
        .unwrap()
        .denials
        .insert(P::AudioMonitor);
    let response = call(
        &app,
        "PUT",
        &format!("/api/access/users/{}", listener.session.user.id),
        Some(&owner),
        serde_json::json!(member),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body.next().await.is_none());
    let permissions = access
        .registry
        .authenticate(listener.token.as_deref().unwrap(), now())
        .unwrap()
        .device
        .permissions;
    assert!(permissions.contains(&P::StudioView) && !permissions.contains(&P::AudioMonitor));
    let listener = paired(&app, &owner, &P::AUDIO_MONITORING).await;
    let response = call(
        &app,
        "GET",
        &endpoint,
        listener.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    access
        .registry
        .revoke(
            &access.registry.authenticate(&owner, now()).unwrap(),
            &listener.session.device.id,
            now(),
        )
        .unwrap();
    // Even an idle subscription must wake without waiting for another frame.
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), body.next())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(access.monitor_slots.available_permits(), 8);
    runtime.close().await;
}

#[tokio::test]
async fn relay_server_settings_logs_and_device_administration_are_independent() {
    let (_directory, _access, app, owner) = fixture();
    let surfaces = [
        ("/api/relay", P::RelayManage),
        ("/api/relay/preview", P::StudioView),
        ("/api/relay/analytics", P::StudioView),
        ("/api/server/settings", P::ServerConfigure),
        ("/api/server/settings/egress", P::ServerConfigure),
        ("/api/server/logs", P::ServerLogsRead),
        ("/api/access/devices", P::AccessManage),
    ];
    for permission in surfaces.iter().map(|(_, p)| *p).chain([P::MediaManage]) {
        let device = paired(&app, &owner, &[permission]).await;
        for (path, required) in surfaces {
            let response = call(
                &app,
                "GET",
                path,
                device.token.as_deref(),
                serde_json::Value::Null,
                None,
            )
            .await;
            assert_eq!(
                response.status(),
                if required == permission {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{permission:?} {path}"
            );
        }
    }
}

#[tokio::test]
async fn sending_with_a_server_integration_requires_its_own_chat_permission() {
    let (_directory, _access, app, owner) = fixture();
    let command = |action| {
        serde_json::to_value(ControlRequest {
            request_id: format!("{}:test", now()),
            project_id: Default::default(),
            workspace_id: "fixture".into(),
            expected_revision: 0,
            action,
        })
        .unwrap()
    };
    for (rights, can_send) in [
        (vec![P::ChatSend], false),
        (
            vec![P::ExtensionsConfigure, P::ExtensionsRun, P::ChatSend],
            false,
        ),
        (vec![P::ServerChatSend], true),
    ] {
        let device = paired(&app, &owner, &rights).await;
        let response = call(
            &app,
            "POST",
            "/api/control/commands",
            device.token.as_deref(),
            command(ControlAction::SendChat {
                targets: vec!["fixture:channel".into()],
                text: "Fixture message".into(),
            }),
            None,
        )
        .await;
        assert_eq!(
            response.status(),
            if can_send {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
    }
}

#[tokio::test]
async fn extension_panel_actions_also_require_server_chat_permission() {
    let (_directory, _access, app, owner) = fixture();
    for (chat_permission, expected) in [
        (P::ChatSend, StatusCode::FORBIDDEN),
        (P::ServerChatSend, StatusCode::OK),
    ] {
        let device = paired(
            &app,
            &owner,
            &[
                P::ExtensionsConfigure,
                P::ExtensionsRun,
                P::ScenesManage,
                P::InteractiveManage,
                chat_permission,
            ],
        )
        .await;
        let response = call(
            &app,
            "POST",
            "/api/control/commands",
            device.token.as_deref(),
            serde_json::to_value(ControlRequest {
                request_id: format!("{}:test", now()),
                project_id: Default::default(),
                workspace_id: "fixture".into(),
                expected_revision: 0,
                action: ControlAction::ExtensionEvent {
                    id: "fixture".into(),
                    action_id: "fixture".into(),
                    value: String::new(),
                    config: None,
                },
            })
            .unwrap(),
            None,
        )
        .await;
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn a_command_waiting_for_the_host_lock_loses_access_on_revocation() {
    let (_dir, access, app, owner) = fixture();
    let device = paired(&app, &owner, &[P::ExtensionsConfigure]).await;
    let command_app = access.protect(
        Router::new()
            .route("/api/control/commands", post(crate::control::command))
            .with_state(access.host.clone()),
    );
    let lock = access.host.command_lock.lock().await;
    let request = call(
        &command_app,
        "POST",
        "/api/control/commands",
        device.token.as_deref(),
        serde_json::to_value(ControlRequest {
            request_id: format!("{}:test", now()),
            project_id: Default::default(),
            workspace_id: "fixture".into(),
            expected_revision: 0,
            action: ControlAction::SetCallbackProxy {
                url: "https://example.invalid".into(),
            },
        })
        .unwrap(),
        None,
    );
    tokio::pin!(request);
    assert!(futures_util::poll!(&mut request).is_pending());
    access
        .registry
        .revoke(
            &access.registry.authenticate(&owner, now()).unwrap(),
            &device.session.device.id,
            now(),
        )
        .unwrap();
    drop(lock);
    assert_eq!(request.await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn source_preview_requires_media_control_permission() {
    let (_directory, access, app, owner) = fixture();
    let mut workspace = acheflow_media_api::workspace::Workspace::default();
    workspace.add_source();
    let request = serde_json::json!({"workspace_id": workspace.id, "project_id": workspace.project_id, "source_id": 1});
    let runtime = &access.host.runtime;
    runtime.install(workspace, false).await.unwrap();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let path = "/api/live/source-preview";
    let refused = call(
        &app,
        "POST",
        path,
        viewer.token.as_deref(),
        request.clone(),
        None,
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(runtime.inputs.lock().unwrap().is_empty());
    let allowed = call(&app, "POST", path, Some(&owner), request, None).await;
    assert_eq!(allowed.status(), StatusCode::OK);
    assert!(runtime.inputs.lock().unwrap().contains_key(&1));
    runtime.close().await;
}

#[tokio::test]
async fn saving_an_output_profile_returns_the_revision_acknowledgment() {
    use acheflow_media_api::{
        live::{OutputProfile, OutputProfileRequest, OutputTarget},
        workspace::{Orientation, Workspace},
    };
    let (_directory, access, app, owner) = fixture();
    let mut workspace = Workspace::default();
    let profile: OutputProfile = serde_json::from_value(serde_json::json!({
        "name": "Test destination", "url": "rtmp://127.0.0.1/live", "key": "fixture",
        "resolution": {"width": 320, "height": 180}, "quality": "Standard",
        "codec": "h264", "encoder": null, "bitrate_kbps": 1000,
        "bitrate_mode": "vbr", "keyframe_interval_secs": 2
    }))
    .unwrap();
    let mut output = serde_json::to_value(&profile).unwrap();
    output["enabled"] = false.into();
    workspace
        .horizontal
        .outputs
        .push(serde_json::from_value(output).unwrap());
    let runtime = &access.host.runtime;
    let status = crate::live::configure(
        axum::extract::State(runtime.clone()),
        Json(workspace.clone()),
    )
    .await
    .unwrap()
    .0;
    let request = OutputProfileRequest {
        project_id: workspace.project_id.clone(),
        workspace_id: workspace.id,
        expected_revision: status.edit_revision,
        target: OutputTarget {
            orientation: Orientation::Horizontal,
            index: 0,
        },
        profile: OutputProfile {
            name: "Renamed destination".into(),
            ..profile
        },
    };
    let body = serde_json::to_value(request).unwrap();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let route = "/api/live/output/profile";
    assert_eq!(status.project_id, Some(workspace.project_id));
    let mut stale = body.clone();
    stale["project_id"] = serde_json::json!("b".repeat(64));
    let rejected = call(&app, "POST", route, Some(&owner), stale, None).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(runtime.saved_state().0, status.edit_revision);
    let denied = call(
        &app,
        "POST",
        route,
        viewer.token.as_deref(),
        body.clone(),
        None,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let response = call(&app, "POST", route, Some(&owner), body, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        value(response).await,
        serde_json::json!({"revision": status.edit_revision + 1})
    );
    let current = runtime.workspace.read().unwrap();
    let saved = &current.as_ref().unwrap().horizontal.outputs[0];
    assert_eq!(saved.name, "Renamed destination");
    assert!(!saved.enabled);
}

#[tokio::test]
async fn telemetry_preserves_short_audio_peaks_for_studio_viewers() {
    use acheflow_media_api::{
        live::{MediaTelemetry, MeterTarget},
        workspace::Workspace,
    };

    let (_directory, access, app, owner) = fixture();
    let mut workspace = Workspace::default();
    workspace.add_source();
    let source_id = workspace.sources[0].id;
    let workspace_id = workspace.id.clone();
    let runtime = &access.host.runtime;
    runtime.install(workspace, true).await.unwrap();
    let input = runtime.inputs.lock().unwrap()[&source_id].clone();
    let track = Arc::new(crate::audio_input::AudioTrack::new(0, "PCM"));
    input.audio_tracks.lock().unwrap().insert(0, track.clone());

    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let chat = paired(&app, &owner, &[P::ChatRead]).await;
    let path = "/api/live/telemetry?after=42";
    let denied = call(
        &app,
        "GET",
        path,
        chat.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    track.publish(&input, 0, Arc::new(vec![i16::MAX, 8000]));
    track.publish(&input, 960, Arc::new(vec![0, 0]));
    let allowed = call(
        &app,
        "GET",
        path,
        viewer.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let telemetry: MediaTelemetry = serde_json::from_value(value(allowed).await).unwrap();
    assert_eq!(telemetry.workspace_id, Some(workspace_id));
    assert!(telemetry.server_load.is_empty());
    assert_eq!(telemetry.load_host, None);
    let managed = call(
        &app,
        "GET",
        path,
        Some(&owner),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(value(managed).await["load_host"], access.server_id());
    assert_eq!(telemetry.meters.len(), 1);
    let reading = &telemetry.meters[0];
    assert_eq!(
        reading.target,
        MeterTarget::Source {
            source_id,
            track_id: 0
        }
    );
    assert_eq!(reading.meter.peak, [0., 0.]);
    assert!(reading.meter.held_peak[0] > 0.99);
    assert!(reading.meter.recently_clipped);
    runtime.close().await;
}

#[tokio::test]
async fn every_api_boundary_requires_authentication_even_with_loopback_proxy_headers() {
    let (_directory, _access, app, _owner) = fixture();
    for (method, path) in [
        ("GET", "/api/live/status"),
        ("GET", "/api/live/telemetry"),
        ("GET", "/api/control/state"),
        ("GET", "/api/server/settings"),
        ("GET", "/api/server/logs"),
        ("PUT", "/api/live/config"),
        ("POST", "/api/live/start"),
        ("POST", "/api/live/stop"),
        ("POST", "/api/live/output/restart"),
        ("POST", "/api/live/mixer"),
        ("POST", "/api/live/take"),
        ("POST", "/api/live/sources"),
        ("POST", "/api/live/scenes"),
        ("POST", "/api/live/format/settings"),
        ("POST", "/api/live/format/start"),
        ("POST", "/api/live/format/stop"),
        ("POST", "/api/live/output/profile"),
        ("POST", "/api/live/outputs"),
        ("GET", "/api/live/preview/horizontal.jpg"),
        ("GET", "/api/live/source/1"),
        ("POST", "/api/live/source-preview"),
        ("POST", "/api/control/executor"),
        ("GET", "/api/access/devices"),
        ("POST", "/api/access/invitations"),
        ("POST", "/api/control/commands"),
        ("POST", "/api/future-route"),
    ] {
        let request = HttpRequest::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:21295")
            .header("x-acheflow-request", "1")
            .header("x-forwarded-for", "127.0.0.1")
            .header("x-forwarded-proto", "https")
            .body(Body::from("{}"))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn studio_and_chat_readers_get_only_their_granted_state_and_cannot_mutate() {
    let (_directory, _access, app, owner) = fixture();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let chat = paired(&app, &owner, &[P::ChatRead]).await;
    let viewer_token = viewer.token.as_deref().unwrap();
    let chat_token = chat.token.as_deref().unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/live/outputs",
            Some(viewer_token),
            serde_json::json!({
                "workspace_id": "fixture", "action": "stop",
                "output": {"orientation": "horizontal", "index": 0}
            }),
            None,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let studio = value(
        call(
            &app,
            "GET",
            "/api/control/state",
            Some(viewer_token),
            serde_json::Value::Null,
            None,
        )
        .await,
    )
    .await;
    assert!(studio["chat"]["entries"].as_array().unwrap().is_empty());
    assert_eq!(studio["extension_settings"], serde_json::json!({}));
    let chat_state = value(
        call(
            &app,
            "GET",
            "/api/control/state",
            Some(chat_token),
            serde_json::Value::Null,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(chat_state["chat"]["entries"].as_array().unwrap().len(), 1);
    assert!(chat_state["scenes"].as_array().unwrap().is_empty());
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/live/status",
            Some(chat_token),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for (method, path) in [
        ("PUT", "/api/live/config"),
        ("POST", "/api/control/executor"),
        ("GET", "/api/server/settings"),
        ("GET", "/api/server/logs"),
    ] {
        assert_eq!(
            call(
                &app,
                method,
                path,
                Some(viewer_token),
                serde_json::json!({}),
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
}

#[tokio::test]
async fn command_permissions_are_enforced_before_execution_and_response_projection() {
    let (_directory, _access, app, owner) = fixture();
    let sender = paired(&app, &owner, &[P::ChatSend]).await;
    let body = serde_json::json!({"workspace_id":"fixture","project_id":"a".repeat(64),"request_id":"fixture","expected_revision":0,"action":{"type":"send_chat","targets":[],"text":"fixture"}});
    let response = call(
        &app,
        "POST",
        "/api/control/commands",
        sender.token.as_deref(),
        body,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = serde_json::json!({"workspace_id":"fixture","project_id":"a".repeat(64),"request_id":"fixture","expected_revision":0,"action":{"type":"set_extension","id":"fixture","enabled":true}});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/control/commands",
            sender.token.as_deref(),
            body,
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let root_session: Session = serde_json::from_value(
        value(
            call(
                &app,
                "GET",
                "/api/access/session",
                Some(&owner),
                serde_json::Value::Null,
                None,
            )
            .await,
        )
        .await,
    )
    .unwrap();
    let scene = Principal(Session {
        project_id: Default::default(),
        device: acheflow_media_api::access::Device {
            permissions: [P::ScenesManage].into_iter().collect(),
            ..root_session.device.clone()
        },
        ..root_session.clone()
    });
    assert!(scene.command(&ControlAction::SetScene {
        scene_id: 1,
        spatial: acheflow_media_api::spatial::SpatialScene::from_canvas(
            &acheflow_media_api::workspace::Resolution {
                width: 16,
                height: 16
            }
        )
    }));
    assert!(!scene.command(&ControlAction::SetExtension {
        id: "fixture".into(),
        enabled: true,
        config: None
    }));
    assert!(!scene.command(&ControlAction::SetCallbackProxy {
        url: "https://callbacks.example".into()
    }));
    let configure = Principal(Session {
        project_id: Default::default(),
        device: acheflow_media_api::access::Device {
            permissions: [P::ExtensionsConfigure].into_iter().collect(),
            ..root_session.device.clone()
        },
        ..root_session
    });
    assert!(configure.command(&ControlAction::SetCallbackProxy {
        url: "https://callbacks.example".into()
    }));
}

#[tokio::test]
async fn browser_cookie_is_host_scoped_http_only_secure_and_csrf_checks_ignore_forwarded_headers() {
    let (_directory, _access, app, owner) = fixture();
    let invitation = value(
        call(
            &app,
            "POST",
            "/api/access/invitations",
            Some(&owner),
            serde_json::json!({"permissions":["acheflow:studio_view"]}),
            None,
        )
        .await,
    )
    .await;
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/api/access/pair")
        .header("host", "studio.example")
        .header("origin", "https://studio.example")
        .header("x-acheflow-request", "1")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"name":"Browser","code":invitation["code"]}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    for flag in [
        "__Host-acheflow_session=",
        "Path=/",
        "HttpOnly",
        "Secure",
        "SameSite=Strict",
    ] {
        assert!(cookie.contains(flag));
    }
    assert!(!cookie.contains("Domain="));
    assert!(value(response).await.get("token").is_none());
    let cookie = cookie.split(';').next().unwrap();
    let request = HttpRequest::builder()
        .uri("/api/access/session")
        .header("host", "studio.example")
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::OK
    );
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/api/access/logout")
        .header("host", "studio.example")
        .header("origin", "https://evil.example")
        .header("x-forwarded-host", "evil.example")
        .header("x-forwarded-proto", "https")
        .header("cookie", cookie)
        .header("x-acheflow-request", "1")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/access/session",
            Some(&owner),
            serde_json::Value::Null,
            Some("http://studio.example")
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn revocation_immediately_rejects_a_previously_valid_device_and_logout_works_for_viewers() {
    let (_directory, _access, app, owner) = fixture();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let path = format!("/api/access/devices/{}", viewer.session.device.id);
    assert_eq!(
        call(
            &app,
            "DELETE",
            &path,
            Some(&owner),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/access/session",
            viewer.token.as_deref(),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/access/logout",
            viewer.token.as_deref(),
            serde_json::json!({}),
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/access/session",
            viewer.token.as_deref(),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn executor_identity_is_device_bound_and_revocation_withdraws_its_registrations() {
    use acheflow_extension_api::client_execution::{
        Capability, ClaimedInstruction, ClientAction, ExecutionOutcome, InstructionRequest,
    };
    use acheflow_media_api::project_events::{EventPage, ProjectEvent};
    use serde_json::json;

    let (_directory, access, app, owner) = fixture();
    let rights = [P::ExtensionsRun, P::ServerChatSend];
    let first = paired(&app, &owner, &rights).await;
    let second = paired(&app, &owner, &rights).await;
    let run_only = paired(&app, &owner, &[P::ExtensionsRun]).await;
    let workspace = {
        let mut saved = access.host.runtime.workspace.write().unwrap();
        let saved = saved.as_mut().unwrap();
        saved.client_capabilities = ["channel-a", "channel-b"]
            .into_iter()
            .map(
                |channel| acheflow_extension_api::client_execution::CapabilityGrant {
                    provider: "executor-fixture".into(),
                    account_id: "bot".into(),
                    channel_id: channel.into(),
                    capabilities: [acheflow_extension_api::client_execution::Capability::ChatSend]
                        .into_iter()
                        .collect(),
                },
            )
            .collect();
        saved.id.clone()
    };
    let project_id = access.host.runtime.saved_state().1.unwrap().project_id;
    let body = serde_json::json!({"workspace_id":workspace,"project_id":project_id,"client_id":"studio-same","operation":{"type":"register","registration":{"version":1,"generation":1,"connections":[{"id":"fixture","provider":"executor-fixture","account_id":"bot","channel_id":"channel-a","capabilities":["chat.send"]}]}}});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/control/executor",
            run_only.token.as_deref(),
            body.clone(),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for (index, device) in [&first, &second].into_iter().enumerate() {
        let mut body = body.clone();
        body["operation"]["registration"]["connections"][0]["channel_id"] =
            serde_json::json!(if index == 0 { "channel-a" } else { "channel-b" });
        let response = call(
            &app,
            "POST",
            "/api/control/executor",
            device.token.as_deref(),
            body.clone(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(value(response).await["client_id"], "studio-same");
    }
    let actors = access
        .host
        .client_execution
        .lock()
        .unwrap()
        .connections(&workspace, now());
    assert_eq!(actors.len(), 2);
    assert_ne!(actors[0].client_id, actors[1].client_id);
    let mut attack = body.clone();
    attack["operation"]["registration"]["generation"] = serde_json::json!(2);
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/control/executor",
            second.token.as_deref(),
            attack,
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let first_actor = actors
        .iter()
        .find(|actor| {
            actor
                .connections
                .iter()
                .any(|c| c.channel_id == "channel-a")
        })
        .unwrap();
    let issued_at = now();
    let instruction_id = format!("{issued_at}:journal");
    access
        .host
        .client_execution
        .lock()
        .unwrap()
        .enqueue(
            &workspace,
            InstructionRequest {
                id: instruction_id.clone(),
                request_id: None,
                client_id: first_actor.client_id.clone(),
                generation: first_actor.generation,
                connection_id: "fixture".into(),
                action: ClientAction::SendChat {
                    text: "private-message-fixture".into(),
                },
                expires_at_ms: issued_at + 10_000,
            },
            issued_at,
        )
        .unwrap();
    let executor = |token, body| call(&app, "POST", "/api/control/executor", token, body, None);
    let claim = executor(
        first.token.as_deref(),
        json!({
            "workspace_id":workspace, "project_id":project_id, "client_id":"studio-same",
            "operation":{"type":"claim","generation":1,"limit":1}
        }),
    )
    .await;
    assert_eq!(claim.status(), StatusCode::OK);
    let claims: Vec<ClaimedInstruction> = serde_json::from_value(value(claim).await).unwrap();
    assert_eq!(claims.len(), 1);
    let report = json!({
        "workspace_id":workspace, "project_id":project_id, "client_id":"studio-same",
        "operation":{"type":"report","generation":1,"receipt":{
            "instruction_id":instruction_id, "lease":claims[0].lease, "outcome":"unknown",
            "external_id":"private-receipt-fixture"
        }}
    });
    assert_eq!(
        executor(second.token.as_deref(), report.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        executor(run_only.token.as_deref(), report.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut foreign = report.clone();
    foreign["workspace_id"] = json!("foreign-workspace");
    assert_eq!(
        executor(first.token.as_deref(), foreign).await.status(),
        StatusCode::CONFLICT
    );
    let mut other_project = report.clone();
    other_project["project_id"] = json!(acheflow_media_api::server_workspace::ProjectId::new());
    assert_eq!(
        executor(first.token.as_deref(), other_project)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let mut wrong_lease = report.clone();
    wrong_lease["operation"]["receipt"]["lease"] = json!(claims[0].lease + 1);
    assert_eq!(
        executor(first.token.as_deref(), wrong_lease).await.status(),
        StatusCode::FORBIDDEN
    );
    let network = access.server_id();
    assert!(
        access
            .registry
            .staged_project_events(&workspace, &project_id, &network)
            .unwrap()
            .is_empty()
    );
    for _ in 0..2 {
        assert_eq!(
            executor(first.token.as_deref(), report.clone())
                .await
                .status(),
            StatusCode::OK
        );
    }
    let staged = access
        .registry
        .staged_project_events(&workspace, &project_id, &network)
        .unwrap();
    assert_eq!(staged.len(), 1);
    project_events::flush(&access).await;
    let path = format!(
        "/api/project-events?workspace_id={workspace}&project_id={project_id}&kind=client_execution"
    );
    let result = call(&app, "GET", &path, Some(&owner), json!(null), None).await;
    assert_eq!(result.status(), StatusCode::OK);
    let document = value(result).await;
    let serialized = document.to_string();
    for private in [
        "private-message-fixture",
        "private-receipt-fixture",
        "account_id",
    ] {
        assert!(!serialized.contains(private));
    }
    let page: EventPage = serde_json::from_value(document).unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].input.source, "executor-fixture");
    assert_eq!(
        page.records[0].input.event,
        ProjectEvent::ClientExecution {
            event_id: instruction_id,
            action: Capability::ChatSend,
            outcome: ExecutionOutcome::Unknown,
        }
    );
    let path = format!("/api/access/devices/{}", first.session.device.id);
    assert_eq!(
        call(
            &app,
            "DELETE",
            &path,
            Some(&owner),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        executor(first.token.as_deref(), report).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let remaining = access
        .host
        .client_execution
        .lock()
        .unwrap()
        .connections(&workspace, now());
    assert_eq!(remaining.len(), 1);
    assert!(
        remaining[0]
            .client_id
            .starts_with(&format!("studio-{}-", second.session.device.id))
    );
}

#[tokio::test]
async fn a_slow_request_cannot_retain_authority_after_device_revocation() {
    let (_directory, _access, app, owner) = fixture();
    let sender = paired(&app, &owner, &[P::ChatSend]).await;
    let (send, receive) = tokio::sync::oneshot::channel::<()>();
    let polled = Arc::new(tokio::sync::Notify::new());
    let body_polled = polled.clone();
    let body = Body::from_stream(futures_util::stream::once(async move {
        body_polled.notify_one();
        receive.await.unwrap();
        Ok::<_,std::io::Error>(axum::body::Bytes::from(serde_json::json!({"workspace_id":"fixture","project_id":"a".repeat(64),"request_id":"fixture","expected_revision":0,"action":{"type":"send_chat","targets":[],"text":"fixture"}}).to_string()))
    }));
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/api/control/commands")
        .header("host", "studio.example")
        .header("content-type", "application/json")
        .header("x-acheflow-request", "1")
        .header(
            "authorization",
            format!("Bearer {}", sender.token.as_deref().unwrap()),
        )
        .body(body)
        .unwrap();
    let pending = tokio::spawn(app.clone().oneshot(request));
    polled.notified().await;
    let path = format!("/api/access/devices/{}", sender.session.device.id);
    assert_eq!(
        call(
            &app,
            "DELETE",
            &path,
            Some(&owner),
            serde_json::Value::Null,
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    send.send(()).unwrap();
    assert_eq!(
        pending.await.unwrap().unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn saved_configuration_is_private_and_import_requires_all_apply_rights() {
    let (_directory, _access, app, owner) = fixture();
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let mut workspace = acheflow_media_api::workspace::Workspace::default();
    workspace.add_source();
    workspace.add_scene(acheflow_media_api::workspace::Orientation::Horizontal);
    workspace
        .horizontal
        .outputs
        .push(acheflow_media_api::workspace::Output {
            protocol: Default::default(),
            name: "Fixture destination".into(),
            url: "rtmp://destination.example/live".into(),
            key: "fixture-output-secret".into(),
            resolution: workspace.horizontal.base.clone(),
            quality: "Standard".into(),
            codec: "h264".into(),
            encoder: None,
            bitrate_kbps: 2500,
            bitrate_mode: Default::default(),
            audio_bitrate_kbps: 128,
            keyframe_interval_secs: 2,
            enabled: false,
            audio: Default::default(),
        });
    let body = serde_json::json!({"expected_revision":0,"expected_project":_access.host.runtime.saved_state().1.as_ref().map(|w| w.target()),"workspace":workspace.server_configuration()});
    let denied = call(
        &app,
        "POST",
        "/api/workspace/import",
        viewer.token.as_deref(),
        body.clone(),
        None,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let response = call(
        &app,
        "POST",
        "/api/workspace/import",
        Some(&owner),
        body.clone(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = value(response).await;
    assert_eq!(saved["workspace"]["id"], workspace.id);
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        saved["summary"]["project_id"],
        workspace.project_id.as_str()
    );
    let mut other = workspace.clone();
    other.project_id = Default::default();
    for (selected, status) in [(&workspace, StatusCode::OK), (&other, StatusCode::CONFLICT)] {
        let path = format!(
            "/api/workspace?workspace_id={}&project_id={}",
            selected.id, selected.project_id
        );
        let response = call(
            &app,
            "GET",
            &path,
            Some(&owner),
            serde_json::Value::Null,
            None,
        )
        .await;
        assert_eq!(response.status(), status);
    }
    let wrong = serde_json::json!({"expected_revision":1,"expected_project":other.target(),"workspace":other});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/workspace/import",
            Some(&owner),
            wrong,
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert!(
        _access
            .host
            .runtime
            .saved_state()
            .1
            .unwrap()
            .same_project(&workspace)
    );

    let old = call(
        &app,
        "GET",
        "/api/workspace",
        viewer.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(old.status(), StatusCode::FORBIDDEN);
    let viewer = paired(&app, &owner, &[P::StudioView]).await;
    let response = call(
        &app,
        "GET",
        "/api/workspace",
        viewer.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    let filtered = value(response).await;
    assert!(filtered["workspace"].is_null());
    assert_eq!(filtered["view"]["sources"][0]["key"], "");
    assert_eq!(filtered["view"]["sources"][0]["url"], "");
    assert!(
        filtered["view"]["extensions"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(!filtered.to_string().contains(&workspace.sources[0].key));
    assert_eq!(filtered["view"]["horizontal"]["outputs"][0]["key"], "");
    assert_eq!(filtered["view"]["horizontal"]["outputs"][0]["url"], "");
    assert!(!filtered.to_string().contains("fixture-output-secret"));
    for grant in [P::ChatRead, P::InteractiveView] {
        let reader = paired(&app, &owner, &[grant]).await;
        let response = call(
            &app,
            "GET",
            "/api/workspace",
            reader.token.as_deref(),
            serde_json::Value::Null,
            None,
        )
        .await;
        let projection = value(response).await;
        assert!(projection["view"]["scenes"].as_array().unwrap().is_empty());
        assert!(projection["view"]["sources"].as_array().unwrap().is_empty());
        assert!(
            projection["view"]["horizontal"]["outputs"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(projection["summary"]["id"], workspace.id);
    }
    assert_eq!(filtered["summary"]["id"], workspace.id);
    let response = call(
        &app,
        "POST",
        "/api/workspace/import",
        Some(&owner),
        body,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    for (token, target, revision, expected) in [
        (
            viewer.token.as_deref(),
            workspace.target(),
            1,
            StatusCode::FORBIDDEN,
        ),
        (
            Some(owner.as_str()),
            other.target(),
            1,
            StatusCode::CONFLICT,
        ),
        (
            Some(owner.as_str()),
            workspace.target(),
            0,
            StatusCode::CONFLICT,
        ),
        (Some(owner.as_str()), workspace.target(), 1, StatusCode::OK),
    ] {
        let response=call(&app,"DELETE","/api/workspace",token,serde_json::json!({"expected_project":target,"expected_revision":revision,"server_id":filtered["server_id"]}),None).await;
        assert_eq!(response.status(), expected);
    }
    assert_eq!(_access.host.runtime.saved_state(), (2, None));
}

#[tokio::test]
async fn server_account_metadata_is_hidden_from_run_only_devices_in_every_snapshot_field() {
    let (_directory, _access, app, owner) = fixture();
    let runner = paired(&app, &owner, &[P::ChatRead, P::ExtensionsRun]).await;
    let response = call(
        &app,
        "GET",
        "/api/control/state",
        runner.token.as_deref(),
        serde_json::Value::Null,
        None,
    )
    .await;
    let snapshot = value(response).await;
    assert_eq!(snapshot["server_providers"][0]["server_owned"], true);
    assert!(snapshot["server_providers"][0]["account_id"].is_null());
    assert!(snapshot["client_executors"].as_array().unwrap().is_empty());
    assert!(!snapshot.to_string().contains("private-account-fixture"));
    let response = call(
        &app,
        "GET",
        "/api/control/state",
        Some(&owner),
        serde_json::Value::Null,
        None,
    )
    .await;
    let snapshot = value(response).await;
    assert_eq!(
        snapshot["server_providers"][0]["account_id"],
        "private-account-fixture"
    );
    assert_eq!(snapshot["client_executors"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn personal_profile_and_link_routes_are_available_without_access_manage() {
    let (_directory, _access, app, owner) = fixture();
    let guest = paired(&app, &owner, &[P::StudioView]).await;
    let token = guest.token.as_deref().unwrap();
    let response = call(
        &app,
        "PUT",
        "/api/access/profile",
        Some(token),
        serde_json::json!({"name":"Participant"}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let profile: Session = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(profile.user.id, guest.session.user.id);
    assert_eq!(profile.user.name, "Participant");
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/access/devices",
            Some(token),
            serde_json::json!({}),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/access/invitations",
            Some(token),
            serde_json::json!({"permissions":["acheflow:studio_view"]}),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/access/link-invitations",
            Some(token),
            serde_json::json!({"permissions":["acheflow:access_manage"]}),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    // The endpoint accepts no caller-selected owner identity.
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/access/link-invitations",
            Some(token),
            serde_json::json!({"permissions":["acheflow:studio_view"], "user_id":"someone-else"}),
            None
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = call(
        &app,
        "POST",
        "/api/access/link-invitations",
        Some(token),
        serde_json::json!({"permissions":["acheflow:studio_view"]}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let code = value(response).await;
    let response = call(
        &app,
        "POST",
        "/api/access/pair",
        None,
        serde_json::json!({"code":code["code"],"name":"My tablet"}),
        None,
    )
    .await;
    let tablet: PairResponse = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(tablet.session.user, profile.user);
    let mine = value(
        call(
            &app,
            "GET",
            "/api/access/my-devices",
            Some(token),
            serde_json::json!({}),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(mine["devices"].as_array().unwrap().len(), 2);
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/api/access/devices/{}", tablet.session.device.id),
            Some(token),
            serde_json::json!({}),
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/access/session",
            tablet.token.as_deref(),
            serde_json::json!({}),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let other = paired(&app, &owner, &[P::StudioView]).await;
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/api/access/devices/{}", other.session.device.id),
            Some(token),
            serde_json::json!({}),
            None
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for (method, path) in [
        ("GET", "/api/access/my-devices"),
        ("PUT", "/api/access/profile"),
        ("POST", "/api/access/link-invitations"),
    ] {
        assert_eq!(
            call(&app, method, path, None, serde_json::json!({}), None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn infrastructure_only_serves_the_directory_without_studio_execution() {
    use crate::{Shutdown, settings::Args};
    use clap::Parser;
    use std::{net::TcpListener, time::Duration};

    let directory = Directory::new();
    let config = directory.path().with_file_name("server.json");
    let workspace = config.with_extension("workspace.json");
    let packages = directory.path().with_extension("packages");
    // A damaged studio or a reserved RTMP socket must not block the directory.
    std::fs::write(&workspace, "unreadable project").unwrap();
    std::fs::write(&packages, "unreadable package store").unwrap();
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(
        &config,
        serde_json::json!({"rtmp_port":reserved.local_addr().unwrap().port()}).to_string(),
    )
    .unwrap();
    let http = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let args = Args::parse_from([
        "acheflow-server",
        "--infrastructure-only",
        "--config",
        config.to_str().unwrap(),
        "--listen",
        &http.to_string(),
    ]);
    let shutdown = Shutdown::new();
    let check = async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let base = format!("http://{http}");
        let info = loop {
            if let Ok(reply) = client.get(format!("{base}/api/server/info")).send().await {
                break reply
                    .json::<acheflow_media_api::server::ServerInfo>()
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(info.rtmp_address.port(), 0);
        let owner = directory.owner();
        let get = |path: &str| client.get(format!("{base}{path}")).bearer_auth(&owner);
        let project = get("/api/workspace")
            .send()
            .await
            .unwrap()
            .json::<acheflow_media_api::server_workspace::WorkspaceState>()
            .await
            .unwrap();
        assert!(project.infrastructure_only);
        assert!(project.workspace.is_none() && project.summary.is_none() && project.view.is_none());
        for path in [
            "/api/access/session",
            "/api/server-membership/connection",
            "/api/server-membership/roster",
            "/api/moderation/workspaces",
        ] {
            assert_eq!(
                get(path).send().await.unwrap().status(),
                StatusCode::OK,
                "{path}"
            );
            assert_eq!(
                client
                    .get(format!("{base}{path}"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED,
                "{path}"
            );
        }
        for path in [
            "/api/live/status",
            "/api/media/cameras",
            "/api/relay",
            "/api/extensions/packages",
            "/api/control/state",
            "/api/access/actions/authorize",
            "/api/workspace/import",
            "/api/control/commands",
            "/api/control/executor",
        ] {
            let response = if matches!(
                path,
                "/api/workspace/import"
                    | "/api/control/commands"
                    | "/api/control/executor"
                    | "/api/access/actions/authorize"
            ) {
                client
                    .post(format!("{base}{path}"))
                    .bearer_auth(&owner)
                    .header("x-acheflow-request", "1")
            } else {
                get(path)
            }
            .send()
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(
            std::fs::read_to_string(workspace).unwrap(),
            "unreadable project"
        );
        assert_eq!(
            std::fs::read_to_string(packages).unwrap(),
            "unreadable package store"
        );
        shutdown.cancel();
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(
            async {
                crate::serve(args, None, shutdown.clone(), Vec::new())
                    .await
                    .unwrap()
            },
            check
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn owner_can_disconnect_offline_without_deleting_local_access() {
    use acheflow_media_api::server_membership::{ServerJoinRequest, ServerRole};
    let (_directory, coordinator, _, key) = fixture();
    let (dir, local, app, owner) = fixture();
    let admin = coordinator.registry.authenticate(&key, now()).unwrap();
    let actor = local.registry.authenticate(&owner, now()).unwrap();
    let link = local
        .registry
        .prepare_upstream(&actor, "http://127.0.0.1:1".into(), now())
        .unwrap();
    let invite = coordinator
        .registry
        .invite_server(&admin, ServerRole::Live, now())
        .unwrap();
    let roster = coordinator
        .registry
        .join_server(
            ServerJoinRequest {
                code: invite.code,
                server_id: local.server_id(),
                name: "Studio".into(),
            },
            Some(&link.token),
            now(),
        )
        .unwrap()
        .roster;
    local
        .registry
        .accept_upstream_roster(roster.clone())
        .unwrap();
    let path = "/api/server-membership/connection";
    let selected = format!(
        "{path}?coordinator={}&revision={}",
        roster.coordinator_id, roster.revision
    );
    let device = paired(&app, &owner, &[P::AccessManage]).await;
    for (url, token, expected) in [
        (path, Some(owner.as_str()), StatusCode::CONFLICT),
        (
            selected.as_str(),
            device.token.as_deref(),
            StatusCode::FORBIDDEN,
        ),
        (selected.as_str(), Some(owner.as_str()), StatusCode::OK),
    ] {
        let response = call(&app, "DELETE", url, token, serde_json::Value::Null, None).await;
        assert_eq!(response.status(), expected);
    }
    assert!(local.registry.upstream().is_none());
    assert!(local.registry.authenticate(&owner, now()).is_some());
    assert_eq!(dir.owner(), owner);
    assert!(local.registry.accept_upstream_roster(roster).is_err());
}

#[tokio::test]
async fn user_administration_and_empty_device_ceiling_are_enforced_over_http() {
    use serde_json::json;
    let (_dir, access, app, owner) = fixture();
    let project = access
        .host
        .runtime
        .saved_state()
        .1
        .unwrap()
        .project_id
        .to_string();
    let users = "/api/access/users";
    let admin = Some(owner.as_str());
    let response = call(
        &app,
        "POST",
        users,
        admin,
        json!({"name":"Alex","server":{"grants":[],"roles":[],"denials":[]},"projects":{(project.clone()):{"grants":["acheflow:chat_read"],"roles":[],"denials":[]}}}),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let id = value(response).await.as_str().unwrap().to_owned();
    let path = format!("{users}/{id}");
    let invitation = value(
        call(
            &app,
            "POST",
            &format!("{path}/invitations"),
            admin,
            json!({}),
            None,
        )
        .await,
    )
    .await;
    let result = value(
        call(
            &app,
            "POST",
            "/api/access/pair",
            None,
            json!({"code":invitation["code"],"name":"Tablet"}),
            None,
        )
        .await,
    )
    .await;
    let pair: PairResponse = serde_json::from_value(result).unwrap();
    assert_eq!(pair.session.user.id, id);
    let token = pair.token.as_deref();
    let device = format!("/api/access/devices/{}", pair.session.device.id);
    for (method, url) in [("GET", users), ("PUT", &device), ("DELETE", &path)] {
        assert_eq!(
            call(&app, method, url, token, json!({}), None)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        call(
            &app,
            "PUT",
            &device,
            admin,
            json!({"ceiling":{"only":[]},"exclusions":[]}),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "PUT",
            &path,
            admin,
            json!({"name":"Updated","server":{"grants":[],"roles":[],"denials":[]},"projects":{(project.clone()):{"grants":["acheflow:studio_view"],"roles":[],"denials":[]}}}),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    let session = "/api/access/session";
    let active = value(call(&app, "GET", session, token, json!({}), None).await).await;
    assert_eq!(active["device"]["permissions"], json!([]));
    assert_eq!(active["user"]["name"], "Updated");
    assert_eq!(
        call(&app, "DELETE", &path, admin, json!({}), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", session, token, json!({}), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn role_grants_and_user_denials_are_checked_on_direct_http_requests() {
    use serde_json::json;
    let (_dir, access, app, owner) = fixture();
    let project = access
        .host
        .runtime
        .saved_state()
        .1
        .unwrap()
        .project_id
        .to_string();
    let admin = Some(owner.as_str());
    let pair = paired(&app, &owner, &[P::ChatRead]).await;
    let token = pair.token.as_deref();
    let roles = "/api/access/roles";
    let copy = json!({"action":"copy","template":"viewer","name":"Read only"});
    assert_eq!(
        call(&app, "POST", roles, token, copy.clone(), None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let role = value(call(&app, "POST", roles, admin, copy, None).await).await;
    assert!(role.is_string());
    let path = format!("/api/access/users/{}", pair.session.user.id);
    let mut user = json!({"name":"Member","server":{"roles":[],"grants":[],"denials":[]},"projects":{(project.clone()):{"roles":[role],"grants":[P::ChatRead],"denials":[P::ChatRead,P::StudioView,P::InteractiveView]}}});
    for expected in [StatusCode::FORBIDDEN, StatusCode::OK] {
        assert_eq!(
            call(&app, "PUT", &path, admin, user.clone(), None)
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", "/api/control/state", token, json!(null), None)
                .await
                .status(),
            expected
        );
        user["projects"][project.as_str()]["denials"] = json!([]);
    }
}

#[tokio::test]
async fn memberships_follow_project_identity_and_never_union_across_devices() {
    use acheflow_media_api::access::{Assignment, Ceiling, DeviceLimits, RoleChange};
    use acheflow_media_api::workspace::Workspace;
    let (_dir, access, app, key) = fixture();
    let registry = &access.registry;
    let runtime = &access.host.runtime;
    let mut first = Workspace::default();
    let mut second = Workspace::default();
    let a = first.project_id.clone();
    let b = second.project_id.clone();
    runtime.install(first.clone(), true).await.unwrap();
    let owner = registry.authenticate(&key, now()).unwrap();
    let copy = |template: &str| {
        registry
            .change_role(
                &owner,
                RoleChange::Copy {
                    template: template.into(),
                    name: template.into(),
                },
                now(),
            )
            .unwrap()
    };
    let reader = copy("viewer");
    let operator = copy("operator");
    let mut alice = UserAccess {
        name: "Alice".into(),
        server: Assignment::default(),
        projects: [
            (
                a.clone(),
                Assignment {
                    roles: [operator.clone(), reader.clone()].into(),
                    ..Default::default()
                },
            ),
            (
                b.clone(),
                Assignment {
                    roles: [reader.clone()].into(),
                    denials: [P::StudioView].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    };
    let uid = registry
        .save_user(&owner, None, alice.clone(), now())
        .unwrap();
    let mut bob = alice.clone();
    bob.name = "Bob".into();
    bob.server.grants.insert(P::AccessManage);
    bob.projects.remove(&b);
    let bid = registry
        .save_user(&owner, None, bob.clone(), now())
        .unwrap();
    let pair = |id: &String, name: &str| {
        let code = registry
            .user_invite(&owner, id.clone(), now())
            .unwrap()
            .code;
        registry.pair(&code, name, name, now()).unwrap()
    };
    let laptop = pair(&uid, "Laptop");
    let phone = pair(&uid, "Phone");
    let admin = pair(&bid, "Admin");
    registry
        .limits(
            &owner,
            &phone.session.device.id,
            DeviceLimits {
                ceiling: Ceiling::Only([P::StudioView].into()),
                exclusions: Default::default(),
            },
            now(),
        )
        .unwrap();
    registry
        .limits(
            &owner,
            &laptop.session.device.id,
            DeviceLimits {
                ceiling: Ceiling::Unrestricted,
                exclusions: [P::MediaManage].into(),
            },
            now(),
        )
        .unwrap();
    let get = |device: &PairResponse| {
        registry
            .authenticate(device.token.as_ref().unwrap(), now())
            .unwrap()
    };
    assert!(get(&laptop).device.permissions.contains(&P::ScenesManage));
    assert!(!get(&laptop).device.permissions.contains(&P::MediaManage));
    assert_eq!(get(&phone).device.permissions, [P::StudioView].into());
    assert!(
        registry
            .save_user(&admin.session, Some(uid.clone()), alice.clone(), now())
            .is_err()
    );
    assert!(
        registry
            .remove_user(&admin.session, owner.user.id.clone(), now())
            .is_err()
    );
    alice
        .projects
        .get_mut(&a)
        .unwrap()
        .denials
        .insert(P::StudioView);
    let update = call(
        &app,
        "PUT",
        &format!("/api/access/users/{uid}"),
        Some(&key),
        serde_json::json!(alice),
        None,
    )
    .await;
    assert!(update.status().is_success());
    let read = |token| {
        call(
            &app,
            "GET",
            "/api/control/state",
            token,
            serde_json::Value::Null,
            None,
        )
    };
    assert_eq!(
        read(phone.token.as_deref()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(read(admin.token.as_deref()).await.status(), StatusCode::OK);
    let pending = registry
        .invite(&owner, [P::StudioView].into(), now())
        .unwrap();
    second.edit_revision = runtime.saved_state().0;
    runtime.install(second, true).await.unwrap();
    let invited = registry
        .pair(&pending.code, "Invited", "peer", now())
        .unwrap();
    assert!(get(&invited).device.permissions.is_empty());
    assert!(registry.current(&laptop.session, now()).is_err());
    assert_eq!(get(&laptop).project_id, b);
    assert!(!get(&laptop).device.permissions.contains(&P::ScenesManage));
    assert!(get(&laptop).device.permissions.contains(&P::ChatRead));
    assert_eq!(
        read(admin.token.as_deref()).await.status(),
        StatusCode::FORBIDDEN
    );
    first.edit_revision = runtime.saved_state().0;
    runtime.install(first, true).await.unwrap();
    assert!(get(&laptop).device.permissions.contains(&P::ScenesManage));
    assert!(get(&invited).device.permissions.contains(&P::StudioView));
    let directory = registry.directory(&owner, now()).unwrap();
    assert!(
        directory
            .audit
            .iter()
            .any(|e| e.actor == owner.user.id && e.action == "user.update" && e.target == uid)
    );
    assert!(
        !serde_json::to_string(&directory.audit)
            .unwrap()
            .contains(&key)
    );
    runtime.close().await;
}

#[tokio::test]
async fn project_api_checks_selected_services_and_preserves_active_edits() {
    use serde_json::json;
    let (_dir, access, app, owner) = fixture();
    let request = |body| call(&app, "POST", "/api/projects", Some(&owner), body, None);
    let created =
        value(request(json!({"action":"create","name":"Show","type_id":"acheflow:live"})).await)
            .await;
    let id = &created["projects"][0]["project_id"];
    assert!(id.is_string(), "{created}");
    let open = json!({"action":"open","project_id":id});
    let response = value(request(open.clone()).await).await;
    let mut w: acheflow_media_api::workspace::Workspace =
        serde_json::from_value(response["workspace"].clone()).unwrap();
    w.edit_revision = access.host.runtime.saved_state().0;
    w.horizontal.fps = 60;
    access.host.runtime.install(w, false).await.unwrap();
    let next = acheflow_media_api::workspace::Workspace {
        edit_revision: access.host.runtime.saved_state().0,
        ..Default::default()
    };
    access.host.runtime.install(next, false).await.unwrap();
    let response = value(request(open.clone()).await).await;
    assert_eq!(response["workspace"]["horizontal"]["fps"], 60);
    access.host.runtime.services.infrastructure();
    let response = value(request(open).await).await;
    assert!(response["workspace"].is_null());
    assert!(response["projects"][0]["availability"]["blockers"][0].is_string());
}

#[tokio::test]
async fn contribution_catalog_requires_a_session_and_uses_device_permissions() {
    let (_dir, access, app, owner) = fixture();
    let path = "/api/access/contributions";
    let get = |token| call(&app, "GET", path, token, serde_json::Value::Null, None);
    assert!(!get(None).await.status().is_success());
    let session = access.registry.authenticate(&owner, now()).unwrap();
    let response = get(Some(&owner)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let catalog = value(response).await;
    assert_eq!(
        catalog["effective_permissions"],
        serde_json::json!(session.device.permissions)
    );
    assert_eq!(catalog["project_id"], serde_json::json!(session.project_id));
    assert!(
        catalog["contributions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["definition"]["id"] == "sample:overview"
                && r["active"] == false
                && r["generation"].is_null())
    );
}
