//! The native event loop must be able to stop its embedded server without a signal.
use std::{ffi::OsString, sync::mpsc, time::Duration};

fn port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn embedding_owner_cancels_and_joins_the_running_backend() {
    let http = port();
    let mut rtmp = port();
    while http == rtmp {
        rtmp = port();
    }
    let args: Vec<OsString> = [
        "acheflow-server".to_owned(),
        "--listen".into(),
        "127.0.0.1".into(),
        "--port".into(),
        http.to_string(),
        "--rtmp-listen".into(),
        "127.0.0.1".into(),
        "--rtmp-port".into(),
        rtmp.to_string(),
        "--config".into(),
        std::env::temp_dir()
            .join(format!("acheflow-embedded-{}.json", std::process::id()))
            .to_string_lossy()
            .into_owned(),
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let shutdown = acheflow_server::Shutdown::new();
    let cancel = shutdown.clone();
    let (sender, completed) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        let result = acheflow_server::run_with_shutdown(args, None, cancel)
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if acheflow_client::server::inspect_local(http)
            .await
            .unwrap()
            .is_some()
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            shutdown.cancel();
            panic!("Embedded backend did not become ready");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    shutdown.cancel();
    completed
        .recv_timeout(Duration::from_secs(12))
        .unwrap()
        .unwrap();
    worker.join().unwrap();
    assert!(std::net::TcpListener::bind(("127.0.0.1", http)).is_ok());
    assert!(std::net::TcpListener::bind(("127.0.0.1", rtmp)).is_ok());
}

#[tokio::test]
async fn registered_service_tracks_real_probe_without_a_new_profile() {
    use acheflow_media_api::server::{Availability, MODERATION, ServiceStatus};
    use acheflow_server::{
        Args, Shutdown,
        services::{Implementation, Registry},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Archive(AtomicBool);
    impl Implementation for Archive {
        fn ready(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
        fn in_use(&self) -> bool {
            false
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("server.json");
    std::fs::write(
        config.with_extension("services.json"),
        r#"["acheflow:moderation","archive:search"]"#,
    )
    .unwrap();
    let http = port();
    let probe = Arc::new(Archive(AtomicBool::new(false)));
    let mut registry = Registry::default();
    registry
        .register(
            "archive",
            "archive:search",
            [MODERATION.into()].into(),
            probe.clone(),
        )
        .unwrap();
    let args = Args {
        config,
        port: Some(http),
        listen: Some("127.0.0.1".into()),
        ..Default::default()
    };
    let shutdown = Shutdown::new();
    let run = acheflow_server::serve_registered(args, None, shutdown.clone(), vec![], registry);
    let inspect = async {
        for expected in [Availability::Failed, Availability::Ready] {
            let info = tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    if let Ok(Some(info)) = acheflow_client::server::inspect_local(http).await {
                        break info;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            let rows = info.services.unwrap();
            assert_eq!(
                rows.iter()
                    .find(|s| s.id == "archive:search")
                    .unwrap()
                    .state,
                expected
            );
            assert!(
                rows.iter()
                    .filter(|s| s.id == MODERATION)
                    .any(ServiceStatus::ready)
            );
            assert_eq!(info.rtmp_address.port(), 0);
            probe.0.store(true, Ordering::Release);
        }
        shutdown.cancel();
    };
    let (result, ()) = tokio::join!(run, inspect);
    result.unwrap();
}
