use super::*;
use acheflow_media_api::{
    access::{Device, Permission, Session},
    control::{ControlAction, ControlSnapshot},
    server_workspace::{WorkspaceState, WorkspaceSummary},
};
use blitz_dom::{Document, DocumentConfig};
use dioxus_native::DioxusDocument;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
struct Harness {
    endpoint: String,
    poll_session: bool,
    access: Cell<Option<crate::server_access::AccessState>>,
    sync: Cell<Option<WorkspaceSync>>,
    live: Cell<Option<crate::live_client::LiveClient>>,
    source_row: Cell<Option<ScopeId>>,
}
fn session() -> Session {
    Session {
        project_id: Default::default(),
        user: acheflow_media_api::access::User {
            id: "fixture-user".into(),
            name: "Fixture".into(),
        },
        server_id: "fixture-server".into(),
        device: Device {
            user_id: "fixture-user".into(),
            id: "fixture-device".into(),
            permissions: Permission::ALL.into(),
            expires_at_ms: u64::MAX,
            name: "Fixture".into(),
        },
    }
}
fn fixture_project() -> acheflow_media_api::server_workspace::ProjectId {
    "a".repeat(64).try_into().unwrap()
}

fn app() -> Element {
    let harness = use_context::<Rc<Harness>>();
    let project = use_signal(|| Workspace {
        id: "fixture-local".into(),
        project_id: fixture_project(),
        server_url: harness.endpoint.clone(),
        ..Default::default()
    });
    let catalog = use_signal(|| {
        let mut catalog = Catalog::default();
        catalog.update_current(project.peek().clone());
        catalog
    });
    let access = crate::server_access::AccessState {
        session: use_signal(|| Some(session())),
        error: use_signal(String::new),
    };
    let access = if harness.poll_session {
        crate::server_access::provide_session(project, |_| async { None })
    } else {
        use_context_provider(|| access)
    };
    harness.access.set(Some(access));
    harness
        .live
        .set(Some(crate::live_client::use_live_client(project)));
    let control = crate::control_client::use_control_client(project);
    let sync = provide(project, catalog, control);
    harness.sync.set(Some(sync));
    rsx! {style {{include_str!("../dashboard.css")}} Notice {} crate::live_client::LiveNotice {}
        div {id:"fixture-control-notice",crate::interaction::Notice {}}
        div {class:"fixture-sources",
            for source in &project.read().sources {
                SourceRow {key:"{source.id}", project, source_id:source.id}
            }
        }
    }
}

#[component]
fn SourceRow(project: Signal<Workspace>, source_id: u32) -> Element {
    if source_id == 1 {
        use_context::<Rc<Harness>>()
            .source_row
            .set(Some(dioxus_core::current_scope_id()));
    }
    rsx! {crate::source_settings::RemoveSource {project,source_id}}
}

fn document(endpoint: &str) -> (DioxusDocument, Rc<Harness>) {
    document_with_session(endpoint, false)
}
fn document_with_session(endpoint: &str, poll_session: bool) -> (DioxusDocument, Rc<Harness>) {
    let harness = Rc::new(Harness {
        endpoint: endpoint.into(),
        poll_session,
        access: Cell::new(None),
        sync: Cell::new(None),
        live: Cell::new(None),
        source_row: Cell::new(None),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    (doc, harness)
}
fn settle(doc: &mut DioxusDocument) {
    for _ in 0..40 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("workspace sync did not settle");
}
async fn until(doc: &mut DioxusDocument, mut condition: impl FnMut() -> bool) {
    for _ in 0..350 {
        settle(doc);
        if condition() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("workspace synchronization timed out");
}
fn state(revision: u64) -> WorkspaceState {
    let project = Workspace {
        id: "fixture-local".into(),
        project_id: fixture_project(),
        edit_revision: revision,
        ..Default::default()
    };
    WorkspaceState {
        infrastructure_only: false,
        server_id: "fixture-server".into(),
        revision,
        summary: Some(WorkspaceSummary {
            id: project.id.clone(),
            project_id: project.project_id.clone(),
            name: project.name.clone(),
        }),
        workspace: Some(project),
        view: None,
    }
}

async fn camera_document() -> (DioxusDocument, Rc<Harness>, tokio::task::JoinHandle<()>) {
    camera_document_with_source_reply(None).await
}

type SourceReply = tokio::sync::oneshot::Sender<axum::http::StatusCode>;
type SourceReplies = tokio::sync::mpsc::UnboundedSender<SourceReply>;

async fn wait_for_source_request(
    doc: &mut DioxusDocument,
    replies: &mut tokio::sync::mpsc::UnboundedReceiver<SourceReply>,
) -> SourceReply {
    let mut reply = None;
    until(doc, || {
        reply = replies.try_recv().ok();
        reply.is_some()
    })
    .await;
    reply.unwrap()
}

async fn camera_document_with_source_reply(
    replies: Option<SourceReplies>,
) -> (DioxusDocument, Rc<Harness>, tokio::task::JoinHandle<()>) {
    use acheflow_media_api::{live::LiveStatus, visual::SourceKind};
    use axum::response::IntoResponse;

    let mut initial = state(1);
    let workspace = initial.workspace.as_mut().unwrap();
    workspace.sources.clear();
    workspace.add_source();
    workspace.add_source();
    workspace.sources[0].kind = SourceKind::Camera {
        device_id: "fixture-camera".into(),
        mode: None,
        mirrored: false,
    };
    let server_state = Arc::new(RwLock::new(initial));
    let read = server_state.clone();
    let app = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(move || {
                let state = read.read().unwrap().clone();
                async move { axum::Json(state) }
            }),
        )
        .route(
            "/api/live/status",
            axum::routing::get(|| async {
                axum::Json(LiveStatus {
                    workspace_id: Some("fixture-local".into()),
                    project_id: Some(fixture_project()),
                    ..Default::default()
                })
            }),
        )
        .route(
            "/api/live/sources",
            axum::routing::post(
                move |axum::Json(request): axum::Json<SourceSettingsRequest>| {
                    let server_state = server_state.clone();
                    let replies = replies.clone();
                    async move {
                        if let Some(replies) = replies {
                            let (send, receive) = tokio::sync::oneshot::channel();
                            replies.send(send).unwrap();
                            let status = receive.await.unwrap();
                            if !status.is_success() {
                                return (
                                    status,
                                    axum::Json(serde_json::json!({
                                        "error": "Source save rejected"
                                    })),
                                )
                                    .into_response();
                            }
                        }
                        let mut state = server_state.write().unwrap();
                        assert_eq!(request.expected_revision, state.revision);
                        let revision = state.revision + 1;
                        let workspace = state.workspace.as_mut().unwrap();
                        assert!(request.edit.apply(workspace, request.source_id).unwrap());
                        workspace.edit_revision = revision;
                        state.revision = revision;
                        axum::Json(SourceSettingsAck { revision }).into_response()
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut doc, harness) = document(&endpoint);
    let live = harness.live.get().unwrap();
    let sync = harness.sync.get().unwrap();
    until(&mut doc, || live.owns() && (sync.ready)()).await;
    sync.resolve(true);
    settle(&mut doc);
    assert!(sync.saved_source(1).is_some());
    (doc, harness, server)
}

#[tokio::test]
async fn camera_mirror_and_mode_apply_when_changed_together() {
    use acheflow_media_api::visual::{CameraMode, SourceKind};

    let (mut doc, harness, server) = camera_document().await;
    let live = harness.live.get().unwrap();
    let sync = harness.sync.get().unwrap();
    let mode = CameraMode {
        width: 3840,
        height: 2160,
        duration_value: 1,
        duration_scale: 60,
    };
    doc.vdom
        .runtime()
        .in_scope(harness.source_row.get().unwrap(), || {
            crate::source_settings::change_camera_settings(
                sync.project,
                1,
                "fixture-camera",
                |_, mirrored| *mirrored = true,
            );
            crate::source_settings::change_camera_settings(
                sync.project,
                1,
                "fixture-camera",
                |selected, _| *selected = Some(mode),
            );
        });
    assert!((live.scoped_pending)());
    until(&mut doc, || !(live.scoped_pending)()).await;
    assert!(live.error.peek().is_none());
    assert!(matches!(
        sync.saved_source(1).unwrap().kind,
        SourceKind::Camera { mode: Some(saved), mirrored: true, .. } if saved == mode
    ));
    assert_eq!(sync.project.peek().edit_revision, 2);
    server.abort();
}

#[tokio::test]
async fn removing_a_saved_camera_reenables_remove_for_remaining_sources() {
    let (mut doc, harness, server) = camera_document().await;
    let live = harness.live.get().unwrap();
    let sync = harness.sync.get().unwrap();
    doc.vdom
        .runtime()
        .in_scope(harness.source_row.get().unwrap(), || {
            crate::source_settings::edit_source(sync.project, 1, SourceEdit::Remove);
        });
    assert!((live.scoped_pending)());
    until(&mut doc, || live.project.peek().sources.len() == 1).await;
    assert_eq!(live.project.peek().sources[0].id, 2);
    until(&mut doc, || !(live.scoped_pending)()).await;
    assert!(
        doc.inner
            .borrow()
            .query_selector(".fixture-sources button:enabled")
            .unwrap()
            .is_some()
    );
    assert!(live.error.peek().is_none());
    server.abort();
}
#[tokio::test]
async fn two_real_ui_clients_follow_server_edits_and_present_conflict_resolution() {
    let shared = Arc::new(RwLock::new(state(1)));
    let read = shared.clone();
    let app = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(move || {
                let response = read.read().unwrap().clone();
                async move { axum::Json(response) }
            }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async { axum::Json(ControlSnapshot::default()) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut a, ha) = document(&endpoint);
    let (mut b, hb) = document(&endpoint);
    until(&mut a, || (ha.sync.get().unwrap().ready)()).await;
    until(&mut b, || (hb.sync.get().unwrap().ready)()).await;
    let mut sa = ha.sync.get().unwrap();
    let sb = hb.sync.get().unwrap();
    sa.project.write().name = "Local unsent title".into();
    {
        let mut next = shared.write().unwrap();
        next.revision = 2;
        let project = next.workspace.as_mut().unwrap();
        project.edit_revision = 2;
        project.horizontal.fps = 25;
    }
    until(&mut a, || sa.project.peek().edit_revision == 2).await;
    until(&mut b, || sb.project.peek().edit_revision == 2).await;
    assert_eq!(sa.project.peek().name, "Local unsent title");
    assert_eq!(sa.project.peek().horizontal.fps, 25);
    assert_eq!(sb.project.peek().horizontal.fps, 25);
    {
        let mut next = shared.write().unwrap();
        next.revision = 3;
        let project = next.workspace.as_mut().unwrap();
        project.edit_revision = 3;
        project.name = "Other client title".into();
    }
    until(&mut a, || (sa.control.sync_conflict)()).await;
    assert_eq!(sa.project.peek().edit_revision, 2);
    assert!(
        a.inner
            .borrow()
            .query_selector_all(".workspace-sync-note button")
            .unwrap()
            .len()
            >= 2
    );
    sa.resolve(false);
    settle(&mut a);
    assert_eq!(sa.project.peek().edit_revision, 3);
    assert_eq!(sa.project.peek().name, "Local unsent title");
    server.abort();
}
#[tokio::test]
async fn a_delayed_control_get_cannot_replace_a_newer_command_response() {
    let delay = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let revision = Arc::new(AtomicU64::new(1));
    let (flag, started, go, read_revision) = (
        delay.clone(),
        entered.clone(),
        release.clone(),
        revision.clone(),
    );
    let get = move || {
        let (flag, started, go, read_revision) = (
            flag.clone(),
            started.clone(),
            go.clone(),
            read_revision.clone(),
        );
        async move {
            let revision = read_revision.load(Ordering::Acquire);
            if flag.swap(false, Ordering::AcqRel) {
                started.notify_one();
                go.notified().await;
            }
            axum::Json(ControlSnapshot {
                workspace_id: Some("fixture-local".into()),
                project_id: Some(fixture_project()),
                revision,
                edit_revision: revision,
                ..Default::default()
            })
        }
    };
    let app = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route("/api/control/state", axum::routing::get(get))
        .route(
            "/api/control/commands",
            axum::routing::post(move || {
                revision.store(2, Ordering::Release);
                async {
                    axum::Json(ControlSnapshot {
                        workspace_id: Some("fixture-local".into()),
                        project_id: Some(fixture_project()),
                        revision: 2,
                        edit_revision: 2,
                        ..Default::default()
                    })
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut doc, harness) = document(&endpoint);
    until(&mut doc, || {
        harness.sync.get().unwrap().control.state.peek().is_some()
    })
    .await;
    delay.store(true, Ordering::Release);
    let mut blocked = Box::pin(entered.notified());
    let mut reached = false;
    for _ in 0..700 {
        settle(&mut doc);
        if futures_util::poll!(blocked.as_mut()).is_ready() {
            reached = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(reached, "the old GET must actually be in flight");
    let mut client = harness.sync.get().unwrap().control;
    doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.command(ControlAction::SetClientCapabilities { grants: vec![] })
    });
    until(&mut doc, || {
        client
            .state
            .peek()
            .as_ref()
            .is_some_and(|s| s.revision == 2)
    })
    .await;
    release.notify_one();
    for _ in 0..30 {
        settle(&mut doc);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(client.state.peek().as_ref().unwrap().revision, 2);
    assert!(!(client.busy)());
    // A revoked/replaced session invalidates an outstanding response even at the same URL.
    let workspace = client.project.peek().clone();
    let identity = doc
        .vdom
        .runtime()
        .in_scope(ScopeId::ROOT, crate::server_access::identity);
    let old = *client.request_generation.peek();
    assert!(doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.response_current(old, &workspace, &identity)
    }));
    *client.request_generation.write() += 1;
    assert!(!doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.response_current(old, &workspace, &identity)
    }));
    server.abort();
}

#[tokio::test]
async fn switching_servers_cancels_a_delayed_workspace_response() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (started, go) = (entered.clone(), release.clone());
    let old = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(move || {
                let (started, go) = (started.clone(), go.clone());
                async move {
                    started.notify_one();
                    go.notified().await;
                    axum::Json(state(100))
                }
            }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async { axum::Json(ControlSnapshot::default()) }),
        );
    let new = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async {
                let mut next = state(1);
                next.workspace.as_mut().unwrap().name = "Second server".into();
                axum::Json(next)
            }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async { axum::Json(ControlSnapshot::default()) }),
        );
    let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = format!("http://{}", a.local_addr().unwrap());
    let second = format!("http://{}", b.local_addr().unwrap());
    let old_server = tokio::spawn(async move { axum::serve(a, old).await.unwrap() });
    let new_server = tokio::spawn(async move { axum::serve(b, new).await.unwrap() });
    let (mut doc, harness) = document(&first);
    let mut blocked = Box::pin(entered.notified());
    let mut reached = false;
    for _ in 0..100 {
        settle(&mut doc);
        if futures_util::poll!(blocked.as_mut()).is_ready() {
            reached = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(reached);
    let mut sync = harness.sync.get().unwrap();
    sync.project.write().server_url = second.clone();
    until(&mut doc, || sync.project.peek().name == "Second server").await;
    release.notify_one();
    for _ in 0..30 {
        settle(&mut doc);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(sync.project.peek().server_url, second);
    assert_eq!(sync.project.peek().edit_revision, 1);
    assert_eq!(sync.project.peek().name, "Second server");
    old_server.abort();
    new_server.abort();
}

#[tokio::test]
async fn live_status_survives_an_interruption_and_refreshes_after_reconnect() {
    use acheflow_media_api::live::{FormatStatus, LiveStatus};
    let phase = Arc::new(AtomicU64::new(0));
    let server_phase = phase.clone();
    let command_phase = phase.clone();
    let access_phase = phase.clone();
    let stop_requests = Arc::new(AtomicU64::new(0));
    let counted_stops = stop_requests.clone();
    let app = axum::Router::new()
        .route(
            "/api/access/session",
            axum::routing::get(move || async move {
                match access_phase.load(Ordering::Acquire) {
                    1 => Err(axum::http::StatusCode::SERVICE_UNAVAILABLE),
                    5 => Err(axum::http::StatusCode::UNAUTHORIZED),
                    _ => Ok(axum::Json(session())),
                }
            }),
        )
        .route(
            "/api/live/status",
            axum::routing::get(move || async move {
                match server_phase.load(Ordering::Acquire) {
                    1 | 3 => Err(axum::http::StatusCode::SERVICE_UNAVAILABLE),
                    5 => Err(axum::http::StatusCode::UNAUTHORIZED),
                    phase => Ok(axum::Json(LiveStatus {
                        workspace_id: Some("fixture-local".into()),
                        project_id: Some(fixture_project()),
                        formats: (phase != 4)
                            .then(|| FormatStatus {
                                orientation: Orientation::Horizontal,
                                frames: if phase == 0 { 30 } else { 60 },
                                applied_scene: None,
                                time_seconds: 1.0,
                                renderer: None,
                                error: None,
                                outputs: vec![],
                                preview_profiles: vec![],
                                audio_buses: vec![],
                                audio_sync: vec![],
                                render_load: Default::default(),
                            })
                            .into_iter()
                            .collect(),
                        ..Default::default()
                    })),
                }
            }),
        )
        .route(
            "/api/live/stop",
            axum::routing::post(move || async move {
                counted_stops.fetch_add(1, Ordering::AcqRel);
                command_phase.store(3, Ordering::Release);
                axum::http::StatusCode::GATEWAY_TIMEOUT
            }),
        )
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async { axum::Json(ControlSnapshot::default()) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut doc, harness) = document_with_session(&endpoint, true);
    let live = harness.live.get().unwrap();
    let access = harness.access.get().unwrap();
    until(&mut doc, || {
        access.session.peek().is_some()
            && live.connection.peek().is_none()
            && live.status.peek().is_some()
    })
    .await;
    let last_status = live.status.peek().clone();
    phase.store(1, Ordering::Release);
    until(&mut doc, || access.session.peek().is_none()).await;
    settle(&mut doc);
    assert_eq!(*live.status.peek(), last_status);
    assert!(live.media_controls_disabled());
    assert!(
        doc.inner
            .borrow()
            .query_selector(".live-notice strong")
            .unwrap()
            .is_some()
    );
    phase.store(2, Ordering::Release);
    until(&mut doc, || live.connection.peek().is_none()).await;
    assert_eq!(live.status.peek().as_ref().unwrap().formats[0].frames, 60);
    assert!(!live.media_controls_disabled());

    let stop = |doc: &DioxusDocument| {
        doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
            live.command(crate::live_client::Action::Stop);
        });
    };
    stop(&doc);
    assert!(*live.busy.peek(), "the authorized stop should be queued");
    until(&mut doc, || {
        !*live.busy.peek() && live.connection.peek().is_some()
    })
    .await;
    assert!(live.running());
    assert!(live.media_controls_disabled());
    assert!(
        live.error
            .peek()
            .as_deref()
            .unwrap()
            .contains("result is unknown")
    );
    stop(&doc);
    assert!(!*live.busy.peek());
    phase.store(4, Ordering::Release);
    until(&mut doc, || live.connection.peek().is_none()).await;
    assert!(!live.running());
    assert_eq!(stop_requests.load(Ordering::Acquire), 1);
    phase.store(5, Ordering::Release);
    until(&mut doc, || live.status.peek().is_none()).await;
    assert!(access.session.peek().is_none());
    server.abort();
}

#[tokio::test]
async fn integration_status_recovers_without_erasing_command_errors() {
    let revision = Arc::new(AtomicU64::new(1));
    let server_revision = revision.clone();
    let app = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(move || async move {
                let revision = server_revision.load(Ordering::Acquire);
                if revision == 0 {
                    return Err((
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(
                            serde_json::json!({"error": "Control status temporarily unavailable"}),
                        ),
                    ));
                }
                Ok(axum::Json(ControlSnapshot {
                    workspace_id: Some("fixture-local".into()),
                    project_id: Some(fixture_project()),
                    revision,
                    channels: vec![acheflow_extension_api::integration::Channel {
                        id: "fixture-channel".into(),
                        stream_id: None,
                        player_url: None,
                        extension_id: "fixture".into(),
                        label: "Fixture".into(),
                        capabilities: vec![],
                        constraints: Default::default(),
                    }],
                    ..Default::default()
                }))
            }),
        )
        .route(
            "/api/control/commands",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(serde_json::json!({"error": "Command was rejected"})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut doc, harness) = document(&endpoint);
    let control = harness.sync.get().unwrap().control;
    until(&mut doc, || control.state.peek().is_some()).await;
    doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        control.command(ControlAction::SetClientCapabilities { grants: vec![] });
    });
    until(&mut doc, || {
        control.error.peek().as_deref() == Some("Command was rejected")
    })
    .await;
    revision.store(0, Ordering::Release);
    let offline_notice = "#fixture-control-notice [role='status']";
    until(&mut doc, || {
        control.connection.peek().as_deref() == Some("Control status temporarily unavailable")
    })
    .await;
    assert_eq!(
        control.error.peek().as_deref(),
        Some("Command was rejected")
    );
    assert!(
        doc.inner
            .borrow()
            .query_selector(offline_notice)
            .unwrap()
            .is_some()
    );
    assert_eq!(control.state.peek().as_ref().unwrap().revision, 1);
    revision.store(2, Ordering::Release);
    until(&mut doc, || {
        control.state.peek().as_ref().unwrap().revision == 2
    })
    .await;
    assert!(
        doc.inner
            .borrow()
            .query_selector(offline_notice)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        control.error.peek().as_deref(),
        Some("Command was rejected")
    );
    assert!(
        doc.inner
            .borrow()
            .query_selector("#fixture-control-notice [role='alert']")
            .unwrap()
            .is_some()
    );
    server.abort();
}

#[tokio::test]
async fn a_timed_out_command_releases_busy_state_and_allows_the_next_command() {
    let first = Arc::new(AtomicBool::new(true));
    let app = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async {
                axum::Json(ControlSnapshot {
                    workspace_id: Some("fixture-local".into()),
                    project_id: Some(fixture_project()),
                    revision: 1,
                    ..Default::default()
                })
            }),
        )
        .route(
            "/api/control/commands",
            axum::routing::post(move || {
                let first = first.clone();
                async move {
                    if first.swap(false, Ordering::AcqRel) {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                    axum::Json(ControlSnapshot {
                        workspace_id: Some("fixture-local".into()),
                        project_id: Some(fixture_project()),
                        revision: 2,
                        ..Default::default()
                    })
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut doc, harness) = document(&endpoint);
    until(&mut doc, || {
        harness.sync.get().unwrap().control.state.peek().is_some()
    })
    .await;
    let client = harness.sync.get().unwrap().control;
    doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.command(ControlAction::SetClientCapabilities { grants: vec![] })
    });
    let mut timed_out = false;
    for _ in 0..1300 {
        settle(&mut doc);
        if !(client.busy)() && client.error.peek().is_some() {
            timed_out = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        timed_out,
        "the production request deadline must release busy state"
    );
    doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.command(ControlAction::SetClientCapabilities { grants: vec![] })
    });
    until(&mut doc, || {
        client
            .state
            .peek()
            .as_ref()
            .is_some_and(|s| s.revision == 2)
    })
    .await;
    assert!(!(client.busy)());
    assert!(client.error.peek().is_none());
    server.abort();
}

#[tokio::test]
async fn a_late_command_response_cannot_replace_state_from_a_new_server() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (started, go) = (entered.clone(), release.clone());
    let old = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async {
                axum::Json(ControlSnapshot {
                    workspace_id: Some("fixture-local".into()),
                    project_id: Some(fixture_project()),
                    revision: 1,
                    ..Default::default()
                })
            }),
        )
        .route(
            "/api/control/commands",
            axum::routing::post(move || {
                let (started, go) = (started.clone(), go.clone());
                async move {
                    started.notify_one();
                    go.notified().await;
                    axum::Json(ControlSnapshot {
                        workspace_id: Some("fixture-local".into()),
                        project_id: Some(fixture_project()),
                        revision: 2,
                        ..Default::default()
                    })
                }
            }),
        );
    let new = axum::Router::new()
        .route(
            "/api/workspace",
            axum::routing::get(|| async { axum::Json(state(0)) }),
        )
        .route(
            "/api/control/state",
            axum::routing::get(|| async {
                axum::Json(ControlSnapshot {
                    workspace_id: Some("fixture-local".into()),
                    project_id: Some(fixture_project()),
                    revision: 5,
                    ..Default::default()
                })
            }),
        );
    let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = format!("http://{}", a.local_addr().unwrap());
    let second = format!("http://{}", b.local_addr().unwrap());
    let old_server = tokio::spawn(async move { axum::serve(a, old).await.unwrap() });
    let new_server = tokio::spawn(async move { axum::serve(b, new).await.unwrap() });
    let (mut doc, harness) = document(&first);
    until(&mut doc, || {
        harness.sync.get().unwrap().control.state.peek().is_some()
    })
    .await;
    let mut client = harness.sync.get().unwrap().control;
    doc.vdom.runtime().in_scope(ScopeId::ROOT, || {
        client.command(ControlAction::SetClientCapabilities { grants: vec![] })
    });
    let mut blocked = Box::pin(entered.notified());
    let mut reached = false;
    for _ in 0..100 {
        settle(&mut doc);
        if futures_util::poll!(blocked.as_mut()).is_ready() {
            reached = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(reached);
    client.project.write().server_url = second;
    until(&mut doc, || {
        client
            .state
            .peek()
            .as_ref()
            .is_some_and(|s| s.revision == 5)
    })
    .await;
    release.notify_one();
    for _ in 0..30 {
        settle(&mut doc);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(client.state.peek().as_ref().unwrap().revision, 5);
    assert!(!(client.busy)());
    old_server.abort();
    new_server.abort();
}

#[tokio::test]
async fn scoped_source_failure_cancels_apply_and_start_and_preserves_draft() {
    use crate::live_client::Action;
    use axum::http::StatusCode;

    let (send, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let (mut doc, harness, server) = camera_document_with_source_reply(Some(send)).await;
    let live = harness.live.get().unwrap();
    let sync = harness.sync.get().unwrap();
    for (name, action) in [
        ("Keep Apply draft", Action::Apply),
        (
            "Keep Start draft",
            Action::Start {
                output: None,
                preview_only: true,
                scenes: [None, None],
            },
        ),
    ] {
        doc.vdom
            .runtime()
            .in_scope(harness.source_row.get().unwrap(), || {
                live.source_edit(1, SourceEdit::Name(name.into()));
                live.command(action);
            });
        let reply = wait_for_source_request(&mut doc, &mut replies).await;
        reply.send(StatusCode::CONFLICT).unwrap();
        until(&mut doc, || !(live.scoped_pending)()).await;
        assert!(!(live.busy)());
        assert_eq!(live.project.peek().sources[0].name, name);
        assert_ne!(sync.saved_source(1).unwrap().name, name);
        let error = live.error.peek();
        let error = error.as_deref().unwrap();
        assert!(error.contains("Source save rejected"), "{error}");
        assert!(error.contains("Changes were kept in your draft"), "{error}");
    }
    server.abort();
}

#[tokio::test]
async fn delayed_scoped_failure_does_not_finish_queue_after_returning_to_connection() {
    use axum::http::StatusCode;

    let (send, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let (mut doc, harness, server) = camera_document_with_source_reply(Some(send)).await;
    let live = harness.live.get().unwrap();
    doc.vdom
        .runtime()
        .in_scope(harness.source_row.get().unwrap(), || {
            live.source_edit(1, SourceEdit::Name("Old draft".into()));
        });
    let old_reply = wait_for_source_request(&mut doc, &mut replies).await;

    // Switch the authenticated identity away and back without changing the saved workspace.
    let mut access = harness.access.get().unwrap();
    let mut alternate = session();
    alternate.device.name = "Alternate device".into();
    access.session.set(Some(alternate));
    until(&mut doc, || !(live.scoped_pending)() && live.owns()).await;
    access.session.set(Some(session()));
    settle(&mut doc);
    until(&mut doc, || live.owns()).await;

    doc.vdom
        .runtime()
        .in_scope(harness.source_row.get().unwrap(), || {
            live.source_edit(1, SourceEdit::Name("New draft".into()));
        });
    let new_reply = wait_for_source_request(&mut doc, &mut replies).await;

    old_reply.send(StatusCode::CONFLICT).unwrap();
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        settle(&mut doc);
        assert!((live.scoped_pending)());
        assert!(live.error.peek().is_none());
    }
    new_reply.send(StatusCode::OK).unwrap();
    until(&mut doc, || !(live.scoped_pending)()).await;
    assert!(live.error.peek().is_none());
    assert_eq!(
        harness.sync.get().unwrap().saved_source(1).unwrap().name,
        "New draft"
    );
    assert_eq!(live.project.peek().edit_revision, 2);
    server.abort();
}
