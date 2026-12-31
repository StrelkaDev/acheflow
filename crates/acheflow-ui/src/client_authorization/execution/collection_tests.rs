use super::*;
use acheflow_media_api::{
    access::{Device, Permission as P, Session, User},
    control::ControlSnapshot,
    live::LiveStatus,
};
use blitz_dom::{Document, DocumentConfig};
use dioxus_native::DioxusDocument;
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
struct Harness {
    cue: Option<std::path::PathBuf>,
    endpoint: String,
    personal: std::cell::Cell<Option<Signal<bool>>>,
}
fn installation() -> acheflow_client::catalog::Installed {
    acheflow_client::catalog::Installed {manifest:serde_json::from_value(json!({"id":"alpha","name":"Fixture","api_version":2,"module":"fixture.wasm","execution_side":"client","services":[],"capabilities":["channel","chat","secret_commit","storage"],"secret_fields":{"access_token":"/token"}})).unwrap(),module:include_bytes!("../../../../acheflow-server/tests/fixtures/domain.wasm").to_vec(),browser_auth:None}
}
fn snapshot() -> ControlSnapshot {
    ControlSnapshot {
        project_id: Some("a".repeat(64).try_into().unwrap()),
        workspace_id: Some("workspace".into()),
        client_capabilities: vec![CapabilityGrant {
            provider: "alpha".into(),
            account_id: "verified-bot".into(),
            channel_id: "channel".into(),
            capabilities: [Capability::ChatRead, Capability::ChatSend].into(),
        }],
        ..Default::default()
    }
}
fn app() -> Element {
    let harness = use_context::<Rc<Harness>>();
    let endpoint = harness.endpoint.clone();
    let personal = use_signal(|| true);
    harness.personal.set(Some(personal));
    let project = use_signal(move || {
        let mut w = crate::project::Workspace {
            project_id: "a".repeat(64).try_into().unwrap(),
            id: "workspace".into(),
            server_url: endpoint,
            ..Default::default()
        };
        let s = w.client_extensions.entry("alpha".into()).or_default();
        s.enabled = true;
        s.config = BTreeMap::from([
            ("server_fixture".into(), "true".into()),
            ("server_authorization_fixture".into(), "true".into()),
        ]);
        w
    });
    let mut live = crate::live_client::use_live_client(project);
    use_effect(move || {
        live.status.set(Some(LiveStatus {
            project_id: Some("a".repeat(64).try_into().unwrap()),
            workspace_id: Some("workspace".into()),
            activated: true,
            ..Default::default()
        }))
    });
    let access = crate::server_access::AccessState {
        session: use_signal(|| {
            Some(Session {
                project_id: Default::default(),
                server_id: "server".into(),
                user: User {
                    id: "user".into(),
                    name: "User".into(),
                },
                device: Device {
                    id: "device".into(),
                    user_id: "user".into(),
                    name: "Device".into(),
                    permissions: [P::StudioView, P::ExtensionsRun, P::ServerChatSend].into(),
                    expires_at_ms: u64::MAX,
                },
            })
        }),
        error: use_signal(String::new),
    };
    use_context_provider(|| access);
    let client = crate::control_client::ControlClient {
        project,
        state: use_signal(|| Some(snapshot())),
        error: use_signal(|| None),
        connection: use_signal(|| None),
        extension_errors: use_signal(Default::default),
        busy: use_signal(|| false),
        sync_conflict: use_signal(|| false),
        request_generation: use_signal(|| 0),
    };
    use_context_provider(|| client);
    let catalog = use_hook(|| {
        let mut c = ClientCatalog::default();
        c.installed.insert("alpha".into(), installation());
        c.installed.insert(
            "cue".into(),
            ClientCatalog::bundled().installed.remove("cue").unwrap(),
        );
        Rc::new(c)
    });
    use_context_provider(|| catalog);
    let sessions: Signal<Sessions> = use_signal(move || {
        let installed = installation();
        let mut local = LocalSession::new(
            installed.manifest,
            &installed.module,
            project.peek().client_extensions["alpha"].config.clone(),
        )
        .unwrap();
        local.bind_workspace("workspace").unwrap();
        local
            .set_secret("access_token", "synthetic-token".into())
            .unwrap();
        local
            .step(
                json!({"type":"local_server_authorize"}),
                &json!({"browser":false}),
                1,
            )
            .unwrap();
        BTreeMap::from([(
            (
                "workspace".into(),
                project.peek().server_url.clone(),
                "alpha".into(),
            ),
            local,
        )])
    });
    use_context_provider(|| sessions);
    if let Some(path) = harness.cue.clone() {
        return rsx! {crate::client_authorization::device::DeviceConsent{id:"cue".to_owned(),journal:path}};
    }
    rsx! {if !personal(){ClientExecutionPanel{id:"alpha"}}}
}
fn settle(doc: &mut DioxusDocument) {
    for _ in 0..40 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("collection UI did not settle");
}
#[tokio::test]
async fn personal_mode_does_not_collect_and_studio_mode_connects_automatically() {
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/api/control/state",
                axum::routing::get(|| async { axum::Json(snapshot()) }),
            )
            .route(
                "/api/live/status",
                axum::routing::get(|| async {
                    axum::Json(LiveStatus {
                        project_id: Some("a".repeat(64).try_into().unwrap()),
                        workspace_id: Some("workspace".into()),
                        activated: true,
                        ..Default::default()
                    })
                }),
            )
            .route(
                "/api/control/executor",
                axum::routing::post(move || {
                    let requests = requests.clone();
                    async move {
                        requests.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    }
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let harness = Rc::new(Harness {
        endpoint,
        cue: None,
        personal: Default::default(),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        settle(&mut doc);
    }
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "Committing credentials must not register a collector"
    );
    harness.personal.get().unwrap().set(false);
    settle(&mut doc);
    let deadline = Instant::now() + Duration::from_secs(3);
    while count.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "Explicit local start did not register a collector: {}",
            doc.inner.borrow().root_element().outer_html()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
        settle(&mut doc);
    }
    harness.personal.get().unwrap().set(true);
    settle(&mut doc);
    let stopped = count.load(Ordering::SeqCst);
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        settle(&mut doc);
    }
    assert_eq!(count.load(Ordering::SeqCst), stopped);
    task.abort();
}

use blitz_traits::{
    events::{
        BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords,
        UiEvent,
    },
    shell::Viewport,
};
fn click(doc: &mut DioxusDocument, selector: &str) {
    let point = {
        let document = doc.inner.borrow();
        let id = document.query_selector(selector).unwrap().unwrap();
        document.get_node(id).unwrap().absolute_position(8., 8.)
    };
    let pointer = |pressed| BlitzPointerEvent {
        id: BlitzPointerId::Mouse,
        is_primary: true,
        coords: PointerCoords {
            page_x: point.x,
            page_y: point.y,
            screen_x: point.x,
            screen_y: point.y,
            client_x: point.x,
            client_y: point.y,
        },
        button: MouseEventButton::Main,
        buttons: if pressed {
            MouseEventButtons::Primary
        } else {
            MouseEventButtons::None
        },
        mods: Modifiers::empty(),
        details: Default::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    };
    doc.handle_ui_event(UiEvent::PointerMove(pointer(false)));
    doc.handle_ui_event(UiEvent::PointerDown(pointer(true)));
    doc.handle_ui_event(UiEvent::PointerUp(pointer(false)));
    settle(doc);
}

#[tokio::test]
async fn desktop_consent_gates_one_visible_wasm_pulse() {
    use acheflow_media_api::control::StudioExecutorRequest;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let reports = Arc::new(AtomicUsize::new(0));
    let received = reports.clone();
    let connection = Arc::new(std::sync::Mutex::new(None::<Connection>));
    let registered = connection.clone();
    let time = now();
    let task = tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/api/control/state",
                axum::routing::get(|| async {
                    let mut value = snapshot();
                    value.client_capabilities = vec![CapabilityGrant {
                        provider: "cue".into(),
                        account_id: "device".into(),
                        channel_id: "pulse".into(),
                        capabilities: [Capability::InteractionTrigger].into(),
                    }];
                    axum::Json(value)
                }),
            )
            .route(
                "/api/control/executor",
                axum::routing::post(
                    move |axum::Json(request): axum::Json<StudioExecutorRequest>| {
                        let received = received.clone();
                        let registered = registered.clone();
                        async move {
                            axum::Json(match request.operation {
                                ExecutorRequest::Register { registration } => {
                                    *registered.lock().unwrap() =
                                        Some(registration.connections[0].clone());
                                    json!(ExecutorStatus {
                                        client_id: request.client_id,
                                        generation: registration.generation,
                                        connections: registration.connections,
                                        expires_at_ms: time + 30000
                                    })
                                }
                                ExecutorRequest::Claim { generation, .. }
                                    if received.load(Ordering::SeqCst) < 2 =>
                                {
                                    let c = registered.lock().unwrap().clone().unwrap();
                                    json!([ClaimedInstruction {
                                        lease: 1,
                                        instruction: Instruction {
                                            workspace_id: "workspace".into(),
                                            client_id: request.client_id,
                                            connection_id: c.id.clone(),
                                            connection: c,
                                            generation,
                                            id: format!("{time}:pulse"),
                                            request_id: None,
                                            action: ClientAction::TriggerInteraction {
                                                id: "cue:pulse".into()
                                            },
                                            state: InstructionState::InFlight,
                                            created_at_ms: time,
                                            expires_at_ms: time + 30000,
                                            external_id: None
                                        }
                                    }])
                                }
                                ExecutorRequest::Report { receipt, .. } => {
                                    assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
                                    received.fetch_add(1, Ordering::SeqCst);
                                    json!({})
                                }
                                ExecutorRequest::Unregister { .. } => {
                                    *registered.lock().unwrap() = None;
                                    json!({})
                                }
                                _ => json!([]),
                            })
                        }
                    },
                ),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let path = std::env::temp_dir().join(format!("acheflow-cue-{}", crate::project::new_token()));
    let harness = Rc::new(Harness {
        cue: Some(path.clone()),
        endpoint,
        personal: Default::default(),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../../../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (720, 480),
        ..Default::default()
    });
    settle(&mut doc);
    assert!(connection.lock().unwrap().is_none());
    click(&mut doc, "button");
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        settle(&mut doc);
        if reports.load(Ordering::SeqCst) == 2 {
            break;
        }
    }
    let html = doc.inner.borrow().root_element().outer_html();
    assert_eq!(reports.load(Ordering::SeqCst), 2, "{html}");
    assert!(
        html.contains("received: 1") || html.contains("устройстве: 1"),
        "{html}"
    );
    click(&mut doc, "button");
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        settle(&mut doc);
        if connection.lock().unwrap().is_none() {
            break;
        }
    }
    assert!(connection.lock().unwrap().is_none());
    task.abort();
    std::fs::remove_dir_all(path).unwrap();
}
