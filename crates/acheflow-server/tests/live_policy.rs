//! Exercise the real HTTP boundary with full owner rights.
use acheflow_client::server::{LaunchConfig, LocalServer};
use acheflow_media_api::{server::ClientMode, workspace::Workspace};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn disabled_live_blocks_owner_publication_but_keeps_relay_and_moderation() {
    let dir = tempfile::tempdir().unwrap();
    let port = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let mut config = LaunchConfig {
        binary: env!("CARGO_BIN_EXE_acheflow-server").into(),
        server_args: vec![],
        directory: dir.path().to_owned(),
        http_port: port(),
        rtmp_port: port(),
        ffmpeg_path: None,
        client_modes: [ClientMode::Relay, ClientMode::Moderation]
            .into_iter()
            .collect(),
        allow_network: false,
        startup_timeout: Duration::from_secs(30),
    };
    while config.http_port == config.rtmp_port {
        config.rtmp_port = port();
    }
    let server = LocalServer::new().unwrap();
    server.start(config.clone()).await.unwrap();
    let file = std::fs::read(dir.path().join("acheflow-server.access.json")).unwrap();
    let access: Value = serde_json::from_slice(&file).unwrap();
    let client = acheflow_client::access::client().unwrap();
    let base = format!("http://127.0.0.1:{}", config.http_port);
    let request = |method, path: &str| {
        client
            .request(method, format!("{base}/api/{path}"))
            .bearer_auth(access["owner_key"].as_str().unwrap())
            .header("x-acheflow-request", "1")
    };
    use reqwest::Method;
    let workspace = Workspace::default();
    let start = json!({"workspace":workspace,"formats":["horizontal"]});
    let target = json!({"workspace_id":workspace.id,"project_id":workspace.project_id});
    for (path, extra) in [
        ("live/start", start.clone()),
        (
            "live/format/start",
            json!({"expected_revision":0,"scenes":[1,null],"preview_only":false}),
        ),
        (
            "live/output/restart",
            json!({"orientation":"horizontal","index":0}),
        ),
        ("live/outputs", json!({"action":"start"})),
        (
            "live/outputs",
            json!({"action":"restart","output":{"orientation":"horizontal","index":0}}),
        ),
    ] {
        let mut body = extra;
        if path != "live/start" {
            body.as_object_mut()
                .unwrap()
                .extend(target.as_object().unwrap().clone());
        }
        let res = request(Method::POST, path)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403, "{path}");
        assert!(
            res.text()
                .await
                .unwrap()
                .contains("Live broadcasting is disabled")
        );
    }
    let status = request(Method::GET, "live/status")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(status["formats"], json!([]));
    assert_eq!(status["activated"], false);
    assert_eq!(status["edit_revision"], 0);
    for path in ["moderation/workspaces", "relay"] {
        request(Method::GET, path)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let relay = json!({"input":"rtmp","port":port(),"stream_key":"fixture-stream-key","outputs":[{"destination":"rtmp://127.0.0.1:19350/live/fixture"}]});
    request(Method::POST, "relay")
        .json(&relay)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    request(Method::DELETE, "relay")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    config.client_modes.insert(ClientMode::Live);
    server.restart(config).await.unwrap();
    // With Live enabled the same empty draft reaches normal scene validation.
    let response = request(Method::POST, "live/start")
        .json(&start)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
    server.stop().await.unwrap();
}
