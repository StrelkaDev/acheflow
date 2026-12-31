//! Exercise the real HTTP boundary with full owner rights.
use acheflow_client::server::{LaunchConfig, LocalServer};
use acheflow_media_api::{server::*, workspace::Workspace};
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
        services: preset("Full Studio")
            .into_iter()
            .filter(|s| s != LIVE)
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
    let apply = |ids: Services| {
        request(Method::PUT, "server/settings/services")
            .json(&ids)
            .send()
    };
    assert_eq!(
        apply(preset("Moderation Server")).await.unwrap().status(),
        409
    );
    assert!(!dir.path().join("acheflow-server.services.json").exists());
    request(Method::DELETE, "relay")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(apply([LIVE.into()].into()).await.unwrap().status(), 409);
    let status = apply(preset("Moderation Server"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Vec<ServiceStatus>>()
        .await
        .unwrap();
    assert_eq!(
        status
            .iter()
            .filter(|s| s.ready())
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        [MODERATION]
    );
    assert_eq!(
        request(Method::GET, "relay").send().await.unwrap().status(),
        403
    );
    let occupied = std::net::TcpListener::bind(("127.0.0.1", config.rtmp_port)).unwrap();
    let partial = apply(preset("Full Studio"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Vec<ServiceStatus>>()
        .await
        .unwrap();
    assert!(
        partial
            .iter()
            .any(|s| s.id == LIVE && s.state == Availability::Failed && s.reason.is_some())
    );
    assert!(partial.iter().any(|s| s.id == RELAY && s.ready()));
    drop(occupied);
    let status = apply(preset("Full Studio"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Vec<ServiceStatus>>()
        .await
        .unwrap();
    assert!(status.iter().all(ServiceStatus::ready), "{status:?}");
    let socket = ("127.0.0.1", config.rtmp_port);
    assert!(std::net::TcpStream::connect(socket).is_ok());
    apply(preset("Moderation Server"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(std::net::TcpStream::connect(socket).is_err());
    assert_eq!(
        serde_json::from_slice::<Services>(
            &std::fs::read(dir.path().join("acheflow-server.services.json")).unwrap()
        )
        .unwrap(),
        preset("Moderation Server")
    );
    config.services.insert(LIVE.into());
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

#[cfg(unix)]
#[tokio::test]
async fn moderation_starts_without_media_and_reports_only_running_services() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let http = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let marker = dir.path().join("unexpected-probe");
    let probe = dir.path().join("ffmpeg");
    std::fs::write(
        &probe,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = LaunchConfig {
        binary: env!("CARGO_BIN_EXE_acheflow-server").into(),
        server_args: vec![],
        directory: dir.path().into(),
        http_port: http.port(),
        rtmp_port: occupied.local_addr().unwrap().port(),
        ffmpeg_path: Some(probe),
        services: preset("Moderation Server"),
        allow_network: false,
        startup_timeout: Duration::from_secs(30),
    };
    let server = LocalServer::new().unwrap();
    let info = server.start(config).await.unwrap().info.unwrap();
    assert_eq!(info.rtmp_address.port(), 0);
    assert_eq!(
        info.services
            .unwrap()
            .into_iter()
            .filter(ServiceStatus::ready)
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [MODERATION]
    );
    let access: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("acheflow-server.access.json")).unwrap(),
    )
    .unwrap();
    let client = acheflow_client::access::client().unwrap();
    for (path, code) in [
        ("moderation/workspaces", 200),
        ("relay", 403),
        ("media/capabilities", 403),
        ("media/cameras", 403),
    ] {
        let res = client
            .get(format!("http://{http}/api/{path}"))
            .bearer_auth(access["owner_key"].as_str().unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code, "{path}");
    }
    server.stop().await.unwrap();
    assert!(!marker.exists());
}
