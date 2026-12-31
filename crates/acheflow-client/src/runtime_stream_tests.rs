use super::*;
#[path = "../../acheflow-control/tests/support/youtube_stream.rs"]
mod fixture;

fn runtime(id: &str, channel: &str) -> ProviderRuntime {
    let catalog = crate::catalog::ClientCatalog::discover_server_at(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../extensions")
            .as_path(),
    );
    let installed = &catalog.installed[id];
    ProviderRuntime::new_for_host(
        installed.manifest.clone(),
        &installed.module,
        Identity {
            workspace_id: "workspace".into(),
            client_id: "client".into(),
            generation: 1,
            connection: Connection {
                channel_label: None,
                player_url: None,
                stream_id: None,
                id: "local".into(),
                provider: id.into(),
                account_id: "account".into(),
                channel_id: channel.into(),
                capabilities: [Capability::ChatRead].into(),
            },
        },
        BTreeMap::from([("video_id".into(), "video".into())]),
        acheflow_extension_api::parts::ExecutionHost::Server,
    )
    .unwrap()
}

#[tokio::test]
async fn real_guests_receive_only_owned_streams_and_stop_discards_late_messages() {
    let mut youtube = runtime("youtube", "stable-channel");
    let mut twitch = runtime("twitch", "b");
    youtube.guest.call(json!({"type":"start","config":{"video_id":"video"},"secrets":["access_token"],"now_ms":1000})).unwrap();
    youtube.guest.call(json!({"type":"http_result","id":"video","status":200,"now_ms":1000,"payload":{"items":[{"id":"video","snippet":{"channelId":"stable-channel"},"liveStreamingDetails":{"activeLiveChatId":"chat"}}]}})).unwrap();
    let opened = youtube
        .guest
        .call(json!({"type":"tick","now_ms":1000}))
        .unwrap();
    let open = opened.iter().find(|e| e["protocol"] == "grpc").unwrap();
    let id = open["id"].clone();
    assert!(!fixture::decoded_request(open).is_empty());
    let bytes = fixture::batch(2, 1, "checkpoint");
    let mut wire = vec![0];
    wire.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    wire.extend_from_slice(&bytes);
    youtube.stream = Some(crate::stream::Stream::new(
        id.as_str().unwrap().into(),
        reqwest::Body::from(wire),
    ));
    youtube
        .turn(json!({"type":"http_stream_open","id":id}), 1000)
        .await
        .unwrap();
    let events = youtube.receive(1001).await.unwrap();
    assert_eq!(events.iter().filter(|e| e["type"] == "chat").count(), 2);
    assert!(events.iter().all(|e| e["type"] != "http_stream"));
    assert!(
        events
            .iter()
            .filter(|e| e["type"] == "chat")
            .all(|e| e["message"]["platform"] == "youtube")
    );
    let events=twitch.turn(json!({"type":"websocket","payload":{"metadata":{"message_type":"notification","subscription_type":"channel.chat.message"},"payload":{"event":{"broadcaster_user_id":"b","message_id":"t1","chatter_user_id":"user","chatter_user_name":"User","message":{"text":"Twitch message"},"badges":[]}}}}),1002).await.unwrap();
    assert_eq!(events.iter().filter(|e| e["type"] == "chat").count(), 1);
    assert!(
        events
            .iter()
            .filter(|e| e["type"] == "chat")
            .all(|e| e["message"]["platform"] == "twitch")
    );
    assert!(twitch.stream.is_none());
    youtube.turn(json!({"type":"stop"}), 1003).await.unwrap();
    assert!(youtube.stream.is_none());
    assert!(
        youtube
            .turn(fixture::event(&id, &bytes, true), 1004)
            .await
            .unwrap()
            .iter()
            .all(|e| e["type"] != "chat")
    );
}

#[tokio::test]
async fn socket_wait_can_be_cancelled_without_losing_the_next_notification() {
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let sender = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        socket.send(Message::Text(json!({"metadata":{"message_type":"notification","subscription_type":"channel.chat.message"},"payload":{"event":{"broadcaster_user_id":"b","message_id":"t1","chatter_user_id":"user","chatter_user_name":"User","message":{"text":"After idle wakeup"},"badges":[]}}}).to_string().into())).await.unwrap();
    });
    let mut twitch = runtime("twitch", "b");
    twitch.socket = Some(
        tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .unwrap()
            .0,
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), twitch.receive_event())
            .await
            .is_err()
    );
    let event = twitch.receive_event().await.unwrap().unwrap();
    // The event is owned before processing, so an idle deadline cannot drop guest effects.
    tokio::time::sleep(std::time::Duration::from_millis(110)).await;
    let effects = twitch.turn(event, 1000).await.unwrap();
    assert_eq!(
        effects.iter().find(|e| e["type"] == "chat").unwrap()["message"]["text"],
        "After idle wakeup"
    );
    sender.await.unwrap();
}

#[tokio::test]
async fn client_dependency_library_is_local_explicit_and_unprivileged() {
    use crate::catalog::{ClientCatalog, Installed};
    use acheflow_extension_api::parts::ExecutionHost;
    use acheflow_media_api::workspace::ExtensionSettings;
    let mut catalog = ClientCatalog::default();
    let module = include_bytes!("../../acheflow-server/tests/fixtures/domain.wasm");
    for (id, caps, contract) in [
        (
            "consumer",
            json!(["service_call", "storage"]),
            json!({"requires":{"echo":{"target":{"capability":"echo","api":"^2"}}}}),
        ),
        (
            "library",
            json!(["service_reply"]),
            json!({"exports":{"echo":{"version":"2.1.0","callers":["consumer"]}}}),
        ),
    ] {
        let manifest:GuestManifest=serde_json::from_value(json!({"id":id,"name":id,"version":"1.0.0","api_version":2,"module":"fixture.wasm","execution_side":"client","capabilities":caps,"dependencies":contract})).unwrap();
        catalog.installed.insert(
            id.into(),
            Installed {
                manifest: manifest
                    .select_part(ExecutionHost::Client)
                    .unwrap()
                    .unwrap(),
                module: module.to_vec(),
                browser_auth: None,
            },
        );
    }
    let mut client = ProviderRuntime::new(
        catalog.installed["consumer"].manifest.clone(),
        module,
        Identity {
            workspace_id: "local".into(),
            client_id: "device".into(),
            generation: 1,
            connection: Connection {
                channel_label: None,
                player_url: None,
                stream_id: None,
                id: "client".into(),
                provider: "consumer".into(),
                account_id: "account".into(),
                channel_id: "channel".into(),
                capabilities: Default::default(),
            },
        },
        Default::default(),
    )
    .unwrap();
    assert!(
        client
            .link_libraries(&catalog, &Default::default())
            .is_err()
    );
    let settings = BTreeMap::from([(
        "library".into(),
        ExtensionSettings {
            enabled: true,
            ..Default::default()
        },
    )]);
    let plan = client.link_libraries(&catalog, &settings).unwrap();
    assert_eq!(plan.order, ["library", "consumer"]);
    client.turn(json!({"type":"start"}), 0).await.unwrap();
    assert_eq!(client.storage, json!({"echo":"hello","provider":"library"}));
    assert!(client.identity.connection.capabilities.is_empty());
}
