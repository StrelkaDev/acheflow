use super::*;
use acheflow_media_api::{
    access::{Device, Permission, Session, User},
    live::{LiveStatus, SourcePreviewRequest},
};
use blitz_dom::{Document, DocumentConfig};
use blitz_traits::{
    events::{
        BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords,
        UiEvent,
    },
    shell::Viewport,
};
use dioxus_native::DioxusDocument;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type PreviewHarness = std::rc::Rc<std::cell::Cell<Option<LiveClient>>>;
fn app() -> Element {
    let harness = try_consume_context::<PreviewHarness>();
    let initial = use_context::<Workspace>();
    let project = use_signal(|| initial);
    let access = crate::server_access::AccessState {
        session: use_signal(|| {
            Some(Session {
                project_id: Default::default(),
                user: User {
                    id: "fixture-user".into(),
                    name: "Fixture".into(),
                },
                server_id: "fixture-server".into(),
                device: Device {
                    id: "fixture-device".into(),
                    user_id: "fixture-user".into(),
                    name: "Fixture".into(),
                    permissions: if harness.is_some() {
                        Permission::WORKSPACE_MANAGEMENT
                            .into_iter()
                            .chain(Permission::AUDIO_MONITORING)
                            .collect()
                    } else {
                        [
                            Permission::StudioView,
                            Permission::MediaManage,
                            Permission::AudioMonitor,
                        ]
                        .into()
                    },
                    expires_at_ms: u64::MAX,
                },
            })
        }),
        error: use_signal(String::new),
    };
    use_context_provider(|| access);
    let client = crate::live_client::use_live_client(project);
    if let Some(h) = &harness {
        h.set(Some(client));
    }
    crate::control_client::use_control_client(project);
    let catalog = use_signal(crate::workspaces::Catalog::default);
    crate::audio_monitor::provide(project, catalog);
    let separate = use_signal(|| None);
    use_context_provider(|| crate::source_settings::SeparateSourcePreview(separate));
    rsx! {style {{include_str!("dashboard.css")}}
        if let Some(source_id)=separate() {
            crate::source_settings::SeparateSourceView {project,source_id}
        } else {
            Studio {project,visible:true}
            if harness.is_some() {LateStatus {}}
        }
    }
}

fn settle(doc: &mut DioxusDocument) {
    for _ in 0..50 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("Studio did not settle");
}

async fn until(doc: &mut DioxusDocument, condition: impl Fn(&DioxusDocument) -> bool) {
    for _ in 0..300 {
        settle(doc);
        if condition(doc) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Studio capture request timed out");
}

fn click(doc: &mut DioxusDocument, selector: &str) {
    let point = {
        let dom = doc.inner.borrow();
        let id = dom.query_selector(selector).unwrap().unwrap();
        dom.get_node(id).unwrap().absolute_position(4., 4.)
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
async fn studio_switches_draft_capture_to_the_selected_scene() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut workspace = Workspace {
        server_url: format!("http://{}", listener.local_addr().unwrap()),
        ..Default::default()
    };
    for _ in 0..4 {
        workspace.add_source();
    }
    let first = workspace.add_scene(Orientation::Horizontal);
    let second = workspace.add_scene(Orientation::Horizontal);
    for (scene, source) in [(first, 1), (first, 2), (second, 1), (second, 3)] {
        workspace.add_layer(scene, source);
    }
    let owner = workspace.target();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let router = axum::Router::new()
        .route(
            "/api/live/status",
            axum::routing::get(move || {
                let owner = owner.clone();
                async move {
                    axum::Json(LiveStatus {
                        workspace_id: Some(owner.workspace_id),
                        project_id: Some(owner.project_id),
                        ..Default::default()
                    })
                }
            }),
        )
        .route(
            "/api/live/source-preview",
            axum::routing::post(
                move |axum::Json(request): axum::Json<SourcePreviewRequest>| {
                    let log = log.clone();
                    async move {
                        log.lock().unwrap().push(request.source_id);
                        axum::Json(())
                    }
                },
            ),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(workspace),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1400, 1000),
        ..Default::default()
    });
    const CAPTURE: &str = ".draft-preview-controls button";
    until(&mut doc, |doc| {
        doc.inner
            .borrow()
            .query_selector(CAPTURE)
            .unwrap()
            .is_some()
    })
    .await;
    assert!(requests.lock().unwrap().is_empty());

    click(&mut doc, CAPTURE);
    let count = |id| {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|&&source| source == id)
            .count()
    };
    until(&mut doc, |_| count(1) == 1 && count(2) == 1).await;
    assert_eq!(count(3) + count(4), 0);

    click(
        &mut doc,
        ".studio-grid > section:first-of-type .field .row > button:nth-of-type(3)",
    );
    until(&mut doc, |_| count(3) >= 1).await;
    until(&mut doc, |_| count(1) >= 2 && count(3) >= 2).await;
    assert_eq!(count(2), 1);
    assert_eq!(count(4), 0);

    click(&mut doc, CAPTURE);
    let previous_requests = requests.lock().unwrap().len();
    let until_after_renewal = tokio::time::Instant::now() + Duration::from_millis(2200);
    until(&mut doc, |_| {
        tokio::time::Instant::now() >= until_after_renewal
    })
    .await;
    assert_eq!(requests.lock().unwrap().len(), previous_requests);
    server.abort();
}

#[tokio::test]
async fn studio_source_preview_switches_between_camera_and_microphone_and_stops_on_close() {
    use acheflow_media_api::{
        audio::{AudioMeter, AudioTrackStatus},
        live::SourceStatus,
        visual::SourceKind,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut workspace = Workspace {
        server_url: format!("http://{}", listener.local_addr().unwrap()),
        ..Default::default()
    };
    workspace.add_source();
    workspace.add_source();
    workspace.sources[0].name = "Camera fixture".into();
    workspace.sources[0].kind = SourceKind::Camera {
        device_id: "fixture-camera".into(),
        mode: None,
        mirrored: false,
    };
    workspace.sources[1].name = "Microphone fixture".into();
    workspace.sources[1].kind = SourceKind::Microphone {
        device_id: "fixture-microphone".into(),
        mode: None,
    };
    let camera = workspace.sources[0].id;
    let microphone = workspace.sources[1].id;
    let owner = workspace.target();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let leases = requests.clone();
    let snapshots = requests.clone();
    let photo = {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode_image(&image::RgbImage::from_pixel(16, 9, image::Rgb([255, 0, 0])))
            .unwrap();
        bytes
    };
    let router = axum::Router::new()
        .route(
            "/api/live/status",
            axum::routing::get(move || {
                let owner = owner.clone();
                async move {
                    let status =
                        |id, width: Option<u32>, height, audio_tracks: Vec<_>| SourceStatus {
                            id,
                            connected: true,
                            received_bytes: 0,
                            bitrate_kbps: 0.,
                            frames: u64::from(width.is_some()),
                            width,
                            height,
                            fps: None,
                            audio: !audio_tracks.is_empty(),
                            audio_tracks,
                            error: None,
                        };
                    axum::Json(LiveStatus {
                        workspace_id: Some(owner.workspace_id),
                        project_id: Some(owner.project_id),
                        sources: vec![
                            status(camera, Some(16), Some(9), vec![]),
                            status(
                                microphone,
                                None,
                                None,
                                vec![AudioTrackStatus {
                                    track_id: 0,
                                    codec: "PCM".into(),
                                    sample_rate: 48_000,
                                    channels: 2,
                                    active: true,
                                    meter: AudioMeter {
                                        peak: [0.5, 0.5],
                                        ..Default::default()
                                    },
                                    error: None,
                                }],
                            ),
                        ],
                        ..Default::default()
                    })
                }
            }),
        )
        .route(
            "/api/live/source-preview",
            axum::routing::post(
                move |axum::Json(request): axum::Json<SourcePreviewRequest>| {
                    let leases = leases.clone();
                    async move {
                        leases.lock().unwrap().push(("lease", request.source_id));
                        axum::Json(())
                    }
                },
            ),
        )
        .route(
            "/api/live/source/{id}",
            axum::routing::get(move |axum::extract::Path(id): axum::extract::Path<u32>| {
                let snapshots = snapshots.clone();
                let photo = photo.clone();
                async move {
                    snapshots.lock().unwrap().push(("video", id));
                    ([(axum::http::header::CONTENT_TYPE, "image/jpeg")], photo)
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(workspace),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1400, 1000),
        ..Default::default()
    });
    settle(&mut doc);
    assert!(requests.lock().unwrap().is_empty());
    const TOGGLE: &str = ".studio-source-preview .panel-heading button";
    click(&mut doc, TOGGLE);
    assert!(requests.lock().unwrap().is_empty());
    click(
        &mut doc,
        ".studio-source-preview button[aria-haspopup=listbox]",
    );
    click(
        &mut doc,
        ".studio-source-preview button[role=option]:nth-child(2)",
    );
    let count = |kind, id| {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|&&(request_kind, source)| request_kind == kind && source == id)
            .count()
    };
    until(&mut doc, |_| {
        count("lease", camera) > 0 && count("video", camera) > 0
    })
    .await;

    click(
        &mut doc,
        ".studio-source-preview button[aria-haspopup=listbox]",
    );
    click(
        &mut doc,
        ".studio-source-preview button[role=option]:nth-child(3)",
    );
    until(&mut doc, |doc| {
        count("lease", microphone) > 0
            && doc
                .inner
                .borrow()
                .query_selector(".studio-source-track [role=meter]")
                .unwrap()
                .is_some()
    })
    .await;
    assert!(
        doc.inner
            .borrow()
            .query_selector(".studio-source-image")
            .unwrap()
            .is_none()
    );
    assert_eq!(count("video", microphone), 0);

    click(
        &mut doc,
        ".studio-source-preview .row.padded > button:not([aria-pressed])",
    );
    until(&mut doc, |doc| {
        let inner = doc.inner.borrow();
        let title = inner.query_selector(".separate-source-view h1").unwrap();
        title.is_some_and(|title| {
            inner.get_node(title).unwrap().text_content() == "Microphone fixture"
        }) && inner
            .query_selector(".separate-source-view .audio-monitor-control button")
            .unwrap()
            .is_some()
    })
    .await;
    click(&mut doc, ".separate-source-view .page-heading button");
    assert!(
        doc.inner
            .borrow()
            .query_selector(".studio-source-track")
            .unwrap()
            .is_none()
    );
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2_200);
    // Any in-flight camera fetch can finish, but no requests are scheduled after close.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let previous = requests.lock().unwrap().len();
    until(&mut doc, |_| tokio::time::Instant::now() >= deadline).await;
    assert_eq!(requests.lock().unwrap().len(), previous);
    server.abort();
}

fn arcade_mixer() -> Element {
    let project = use_signal(|| {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.sources[0].kind = acheflow_media_api::visual::SourceKind::Arcade;
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene, 1);
        workspace
    });
    crate::live_client::use_live_client(project);
    let catalog = use_signal(crate::workspaces::Catalog::default);
    crate::audio_monitor::provide(project, catalog);
    rsx! {
        style {{include_str!("dashboard.css")}}
        crate::studio_mixer::StudioMixer{project,orientation:Orientation::Horizontal,visible:true}
    }
}

fn arcade_document() -> DioxusDocument {
    let mut doc = DioxusDocument::new(
        VirtualDom::new(arcade_mixer),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1400, 1000),
        ..Default::default()
    });
    settle(&mut doc);
    doc
}

const ARCADE_LISTEN: &str =
    ".studio-mixer-channel:not(.studio-mixer-bus) .audio-monitor-control button";
const PROGRAM_LISTEN: &str = ".studio-mixer-bus .audio-monitor-control button";

#[tokio::test]
async fn arcade_draft_enables_listen_on_source_and_program() {
    let doc = arcade_document();
    for selector in [ARCADE_LISTEN, PROGRAM_LISTEN] {
        assert!(
            doc.inner
                .borrow()
                .query_selector(&format!("{selector}:not([disabled])"))
                .unwrap()
                .is_some(),
            "{selector}"
        );
    }
}

#[tokio::test]
#[ignore = "requires a real audio output device"]
async fn arcade_listen_switches_and_stops_on_device() {
    let mut doc = arcade_document();
    for selector in [ARCADE_LISTEN, PROGRAM_LISTEN] {
        click(&mut doc, selector);
        until(&mut doc, |doc| {
            doc.inner
                .borrow()
                .query_selector(&format!("{selector}[aria-pressed=true]"))
                .unwrap()
                .is_some()
        })
        .await;
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            settle(&mut doc);
        }
        assert!(
            doc.inner
                .borrow()
                .query_selector(".audio-monitor-control [role=alert]")
                .unwrap()
                .is_none()
        );
    }
    click(&mut doc, PROGRAM_LISTEN);
    assert!(
        doc.inner
            .borrow()
            .query_selector(".audio-monitor-control button[aria-pressed=true]")
            .unwrap()
            .is_none()
    );
}

// Render after Studio to inject the second status before Blitz flushes the
// first set of mutations. The busy flag arms a single immediate stop.
#[component]
fn LateStatus() -> Element {
    let mut client = use_context::<LiveClient>();
    if client.running() && *client.busy.peek() {
        client.busy.set(false);
        client.status.write().as_mut().unwrap().formats.clear();
    }
    rsx! {}
}
#[tokio::test]
async fn arcade_program_start_and_stop_in_one_dom_batch() {
    use acheflow_media_api::{
        audio::AudioBusStatus,
        live::{AppliedScene, FormatStatus},
    };
    let mut workspace = Workspace::default();
    workspace.add_source();
    workspace.sources[0].kind = acheflow_media_api::visual::SourceKind::Arcade;
    let orientation = Orientation::Horizontal;
    let scene = workspace.add_scene(orientation);
    workspace.add_layer(scene, 1);
    let mut status = LiveStatus {
        workspace_id: Some(workspace.id.clone()),
        project_id: Some(workspace.project_id.clone()),
        ..Default::default()
    };
    let harness = PreviewHarness::default();
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app)
            .with_root_context(workspace)
            .with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let mut client = harness.get().unwrap();
    client.status.set(Some(status.clone()));
    settle(&mut doc);
    for immediate_stop in [false, true, false] {
        client.busy.set(immediate_stop);
        status.formats.push(FormatStatus {
            orientation,
            applied_scene: Some(AppliedScene {
                id: scene,
                name: "Arcade".into(),
            }),
            time_seconds: 0.,
            renderer: None,
            error: None,
            frames: 1,
            outputs: vec![],
            preview_profiles: vec![],
            audio_sync: vec![],
            render_load: Default::default(),
            audio_buses: vec![AudioBusStatus {
                scene_id: scene,
                bus_id: 1,
                name: "Program".into(),
                meter: Default::default(),
            }],
        });
        client.status.set(Some(status.clone()));
        settle(&mut doc);
        assert_eq!(
            doc.inner
                .borrow()
                .query_selector(".studio-program")
                .unwrap()
                .is_some(),
            !immediate_stop
        );
        status.formats.clear();
        client.status.set(Some(status.clone()));
        settle(&mut doc);
    }
}
