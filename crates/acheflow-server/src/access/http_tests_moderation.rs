use super::*;
use axum::routing::get;
use std::time::Duration;

/// Exercise the same reads as Studio's remote monitor on an independent TCP session.
pub(crate) async fn disconnect(runtime: crate::live::RuntimeState, workspace: &str) {
    let dir = tests::Directory::new();
    let host = crate::control::ControlHost::new(runtime.clone());
    *host.installed.write().unwrap() = crate::extension_registry::discover_at(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions"),
    );
    host.snapshot(0, 1);
    crate::workspace_extensions::set_extension(
        &host,
        workspace,
        "sample",
        true,
        Some(&[("sample:write".into(), "true".into())].into()),
    )
    .await
    .unwrap();
    let snapshot = host.snapshot(0, 1);
    let status = snapshot
        .extensions
        .iter()
        .find(|e| e.id == "sample")
        .unwrap();
    let instance = status.instance_id.as_ref().unwrap();
    let manage = |index: usize| {
        let call = acheflow_extension_api::registration::Invocation::from(&status.entries[index]);
        let host = host.clone();
        async move {
            host.invoke_entry(workspace, "sample", instance, &call)
                .await
                .unwrap()
        }
    };
    manage(0).await;
    manage(2).await;
    let access = Access::open(dir.path(), host.clone()).unwrap();
    let app = access.protect(
        access
            .routes()
            .merge(crate::server_workspace::routes(host.clone()))
            .merge(crate::relay::routes(runtime.clone()))
            .route(
                "/api/control/state",
                get(crate::control::snapshot).with_state(host.clone()),
            )
            .route(
                "/api/live/status",
                get(crate::live::status).with_state(runtime.clone()),
            )
            .route(
                "/api/live/preview/{format}",
                get(crate::live::preview).with_state(runtime.clone()),
            ),
    );
    let device = super::http_tests::paired(
        &app,
        &dir.owner(),
        &[
            P::StudioView,
            P::ModerationMode,
            P::InteractiveView,
            P::ChatRead,
        ],
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = acheflow_client::access::client().unwrap();
    let get = |path: &str| {
        client
            .get(format!("{url}{path}"))
            .bearer_auth(device.token.as_ref().unwrap())
            .timeout(Duration::from_secs(3))
    };
    for path in ["/api/workspace", "/api/control/state"] {
        assert_eq!(
            get(path).send().await.unwrap().status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let status = get("/api/live/status?include_load=false")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<acheflow_media_api::live::LiveStatus>()
        .await
        .unwrap();
    assert!(status.server_load.is_empty());
    assert_eq!(status.workspace_id.as_deref(), Some(workspace));
    let preview = format!("/api/live/preview/horizontal.jpg?workspace={workspace}");
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let frame = get(&preview).send().await.unwrap();
            if frame.status() == StatusCode::OK {
                assert!(frame.bytes().await.unwrap().starts_with(&[0xff, 0xd8]));
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap();
    let owner = access.registry.authenticate(&dir.owner(), now()).unwrap();
    access
        .registry
        .revoke(&owner, &device.session.device.id, now())
        .unwrap();
    assert_eq!(
        get(&preview).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    drop(client);
    task.abort();
    let _ = task.await;
    let frames = runtime.status().await.formats[0].frames;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let running = runtime.status().await;
    manage(0).await;
    manage(2).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if serde_json::to_string(&host.snapshot(0, 1).panels)
                .unwrap()
                .contains(r#""value":"2""#)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(host.extension_is_live(workspace, "sample", instance));
    crate::workspace_extensions::set_extension(&host, workspace, "sample", false, None)
        .await
        .unwrap();
    assert!(running.formats[0].frames > frames);
    assert!(running.formats[0].time_seconds > status.formats[0].time_seconds);
}
