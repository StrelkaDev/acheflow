use super::*;
use acheflow_client::server::{LocalServer, Phase, Status};
use blitz_dom::{Document, DocumentConfig};
use blitz_traits::{
    events::{
        BlitzKeyEvent, BlitzPointerEvent, BlitzPointerId, KeyState, MouseEventButton,
        MouseEventButtons, PointerCoords, UiEvent,
    },
    shell::Viewport,
};
use dioxus_native::DioxusDocument;
use std::{cell::Cell, rc::Rc, sync::Arc};

#[derive(Default)]
struct Harness {
    state: Cell<Option<ServerState>>,
    catalog: Cell<Option<Signal<crate::workspaces::Catalog>>>,
    project: Cell<Option<Signal<Workspace>>>,
    server_logs: Cell<bool>,
}
fn app() -> Element {
    let harness = use_context::<Rc<Harness>>();
    let state = ServerState {
        available: use_signal(|| Some(false)),
        info: use_signal(|| None),
        error: use_signal(String::new),
        busy: use_signal(|| false),
        operation: use_signal(|| 0),
        process: use_signal(Default::default),
        external: use_signal(|| None),
        logs: use_signal(Vec::new),
    };
    use_context_provider(|| state);
    let access = crate::server_access::AccessState {
        session: use_signal(|| {
            use acheflow_media_api::access::{Device, Permission, Session, User};
            harness.server_logs.get().then(|| Session {
                project_id: Default::default(),
                server_id: "fixture".into(),
                user: User {
                    id: "fixture".into(),
                    name: "Fixture".into(),
                },
                device: Device {
                    user_id: "fixture".into(),
                    id: "fixture".into(),
                    name: "Fixture".into(),
                    permissions: [
                        Permission::ServerLogsRead,
                        Permission::RelayMode,
                        Permission::ModerationMode,
                    ]
                    .into_iter()
                    .collect(),
                    expires_at_ms: u64::MAX,
                },
            })
        }),
        error: use_signal(String::new),
    };
    use_context_provider(|| access);
    use_context_provider(|| Some(Arc::new(LocalServer::new().unwrap())));
    let project = use_signal(|| Workspace {
        server_url: "https://remote.example".into(),
        ..Default::default()
    });
    let catalog = use_signal(crate::workspaces::Catalog::default);
    let control = crate::control_client::ControlClient {
        project,
        state: use_signal(|| None),
        error: use_signal(|| None),
        connection: use_signal(|| None),
        extension_errors: use_signal(Default::default),
        busy: use_signal(|| false),
        sync_conflict: use_signal(|| false),
        request_generation: use_signal(|| 0),
    };
    use_context_provider(|| control);
    let storage_status = use_signal(|| crate::workspaces::StorageStatus::Saved);
    let effects = use_signal(|| false);
    harness.state.set(Some(state));
    harness.project.set(Some(project));
    harness.catalog.set(Some(catalog));
    let section = use_signal(|| "Servers");
    use acheflow_media_api::access::Permission as Grant;
    let modes = [
        (LIVE, Grant::LiveMode, "Live"),
        (RELAY, Grant::RelayMode, "Relay"),
        (MODERATION, Grant::ModerationMode, "Moderation"),
    ]
    .into_iter()
    .filter(|(service, permission, _)| service_allowed(service, *permission))
    .map(|(_, _, name)| name)
    .collect::<Vec<_>>();
    rsx! {style {{include_str!("../dashboard.css")}}div {class:"content",
        for mode in modes {span {"data-allowed-mode":mode}}
        crate::dashboard::Network {project,catalog,storage_status,section,status:"Local draft"}
        crate::dashboard::GeneralSettings {effects,project,catalog}
    }}
}
fn settle(doc: &mut DioxusDocument) {
    for _ in 0..40 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("server settings did not settle");
}
fn exists(doc: &DioxusDocument, selector: &str) -> bool {
    doc.inner
        .borrow()
        .query_selector(selector)
        .unwrap()
        .is_some()
}
fn press(doc: &mut DioxusDocument, key: Key, code: Code) {
    let mut event = BlitzKeyEvent {
        key,
        code,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: None,
    };
    doc.handle_ui_event(UiEvent::KeyDown(event.clone()));
    event.state = KeyState::Released;
    doc.handle_ui_event(UiEvent::KeyUp(event));
    settle(doc);
}
fn focus(doc: &mut DioxusDocument, selector: &str) {
    let id = doc
        .inner
        .borrow()
        .query_selector(selector)
        .unwrap()
        .unwrap();
    doc.inner.borrow_mut().set_focus_to(id);
}

#[tokio::test]
async fn device_access_opens_from_its_own_tab_with_keyboard_and_masks_invitation() {
    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1000, 1000),
        ..Default::default()
    });
    settle(&mut doc);
    assert!(!exists(&doc, ".access-connect-card"));
    for _ in 0..2 {
        focus(&mut doc, "#network-overview");
        press(&mut doc, Key::Named(NamedKey::Enter), Code::Enter);
        assert!(exists(&doc, ".network-summary-card"));
        focus(&mut doc, "#network-servers");
        press(&mut doc, Key::Named(NamedKey::Enter), Code::Enter);
        assert!(exists(&doc, ".server-settings"));
        assert!(!exists(&doc, ".network-summary-card"));
    }
    focus(&mut doc, "#network-devices");
    press(&mut doc, Key::Named(NamedKey::Enter), Code::Enter);
    assert!(exists(&doc, ".access-connect-card"));
    assert!(exists(&doc, ".access-connect-form input[type='password']"));
    assert!(exists(&doc, "#access-connect[disabled]"));
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (390, 844),
        ..Default::default()
    });
    settle(&mut doc);
    {
        let document = doc.inner.borrow();
        for selector in [
            ".access-connect-card",
            ".access-connect-form input[type='password']",
            "#access-connect",
        ] {
            let id = document.query_selector(selector).unwrap().unwrap();
            let node = document.get_node(id).unwrap();
            let left = node.absolute_position(0., 0.).x;
            let right = left + node.final_layout().size.width;
            assert!(
                left >= 0. && right <= 390.,
                "{selector} exceeds the mobile viewport: {left}..{right}"
            );
        }
    }
    focus(&mut doc, "#network-servers");
    press(&mut doc, Key::Character(" ".into()), Code::Space);
    assert!(!exists(&doc, ".access-connect-card"));
}

#[tokio::test]
async fn settings_logs_open_with_keyboard_and_switch_between_client_and_server() {
    crate::diagnostics::record("error", "fixture", "Fixture log line: HTTP/2 unavailable");
    let harness = Rc::new(Harness::default());
    harness.server_logs.set(true);
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1000, 1000),
        ..Default::default()
    });
    settle(&mut doc);
    let mut state = harness.state.get().unwrap();
    let address = "127.0.0.1:12345".parse().unwrap();
    state.info.set(Some(ServerInfo {
        services: Some(
            [LIVE, RELAY]
                .into_iter()
                .map(|id| ServiceStatus {
                    id: id.into(),
                    requires: Services::new(),
                    state: Availability::Ready,
                    reason: None,
                })
                .collect(),
        ),
        protocol_version: 1,
        version: "fixture".into(),
        process_id: 1,
        managed_instance: None,
        desktop_attached: false,
        http_address: address,
        rtmp_address: address,
    }));
    settle(&mut doc);
    assert!(exists(&doc, "[data-allowed-mode=Relay]"));
    assert!(!exists(
        &doc,
        "[data-allowed-mode=Live], [data-allowed-mode=Moderation]"
    ));
    focus(&mut doc, "#settings-logs");
    press(&mut doc, Key::Named(NamedKey::Enter), Code::Enter);
    for _ in 0..5 {
        tokio::task::yield_now().await;
        settle(&mut doc);
    }
    assert!(exists(&doc, "#settings-logs[aria-pressed='true']"));
    assert!(exists(
        &doc,
        "#diagnostic-log[aria-label='Client log entries']"
    ));
    let text = doc
        .inner
        .borrow()
        .query_selector("#diagnostic-log")
        .unwrap()
        .unwrap();
    assert!(
        doc.inner
            .borrow()
            .get_node(text)
            .unwrap()
            .text_content()
            .contains("Fixture log line")
    );
    if let Ok(path) = std::env::var("ACHEFLOW_LOGS_PREVIEW") {
        std::fs::write(path, doc.inner.borrow().root_element().outer_html()).unwrap();
    }
    focus(&mut doc, "#logs-pause");
    press(&mut doc, Key::Character(" ".into()), Code::Space);
    assert!(exists(&doc, "#logs-pause[aria-pressed='true']"));
    click(&mut doc, "#logs-server");
    assert!(exists(
        &doc,
        "#diagnostic-log[aria-label='Server log entries']"
    ));
    assert!(!exists(&doc, ".startup-logs"));
    let text = doc
        .inner
        .borrow()
        .query_selector("#diagnostic-log")
        .unwrap()
        .unwrap();
    assert!(
        !doc.inner
            .borrow()
            .get_node(text)
            .unwrap()
            .text_content()
            .contains("Fixture log line")
    );
    click(&mut doc, "#settings-general");
    assert!(exists(&doc, "#settings-general[aria-pressed='true']"));
    assert!(!exists(&doc, "#diagnostic-log"));
    assert!(!exists(&doc, "#local-server-start"));
}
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
#[test]
fn network_access_is_opt_in_and_restores_from_preferences() {
    let old = r#"{"start_with_client":true,"keep_running_on_exit":false,"http_port":21295,"rtmp_port":1935}"#;
    let preferences: ServerPreferences = serde_json::from_str(old).unwrap();
    assert_eq!(
        serde_json::to_value(preferences).unwrap()["allow_network"],
        false
    );
    let network = r#"{"allow_network":true}"#;
    let preferences: ServerPreferences = serde_json::from_str(network).unwrap();
    assert_eq!(
        serde_json::to_value(preferences).unwrap()["allow_network"],
        true
    );
}

#[tokio::test]
async fn server_panel_refreshes_encoder_inventory_when_the_selected_server_restarts() {
    use acheflow_media_api::MediaCapabilities;
    use std::sync::atomic::{AtomicU32, Ordering};

    let revision = Arc::new(AtomicU32::new(1));
    let response_revision = revision.clone();
    let api = axum::Router::new().route(
        "/api/media/capabilities",
        axum::routing::get(move || {
            let version = response_revision.load(Ordering::Relaxed);
            async move {
                axum::Json(MediaCapabilities {
                    available: true,
                    version: Some(format!("Test FFmpeg build {version}")),
                    ..Default::default()
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });

    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig {
            font_ctx: Some(crate::font_context()),
            ..Default::default()
        },
    );
    doc.initial_build();
    let mut project = harness.project.get().unwrap();
    let mut state = harness.state.get().unwrap();
    doc.vdom.in_scope(ScopeId::APP, || {
        project.write().server_url = format!("http://{address}")
    });
    let info = |process_id| ServerInfo {
        services: None,
        protocol_version: 1,
        version: "test".into(),
        process_id,
        managed_instance: None,
        desktop_attached: false,
        http_address: address,
        rtmp_address: "127.0.0.1:1935".parse().unwrap(),
    };
    doc.vdom
        .in_scope(ScopeId::APP, || state.info.set(Some(info(1))));
    let wait_for = |doc: &mut DioxusDocument, expected: &str| {
        settle(doc);
        let dom = doc.inner.borrow();
        let panel = dom
            .query_selector(".server-settings > .ffmpeg-status")
            .unwrap()
            .unwrap();
        dom.get_node(panel)
            .unwrap()
            .text_content()
            .contains(expected)
    };
    assert!(!exists(&doc, "#local-ffmpeg-path"));
    for version in [1, 2] {
        if version == 2 {
            revision.store(2, Ordering::Relaxed);
            doc.vdom
                .in_scope(ScopeId::APP, || state.info.set(Some(info(2))));
        }
        let expected = format!("Test FFmpeg build {version}");
        let shown = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !wait_for(&mut doc, &expected) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(shown.is_ok(), "{expected} was not shown in Server settings");
    }
    server.abort();
}

#[tokio::test]
async fn server_controls_follow_ownership_and_preferences_work_with_keyboard() {
    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1000, 1000),
        ..Default::default()
    });
    settle(&mut doc);
    assert!(!exists(&doc, "#local-server-start"));
    assert!(exists(&doc, ".server-settings #use-local-server"));
    click(&mut doc, "#settings-local-server");
    assert!(exists(&doc, ".local-server .startup-logs"));
    assert!(exists(&doc, ".local-server #local-ffmpeg-path"));
    click(&mut doc, "#local-mode-Live");
    assert!(exists(&doc, "#local-mode-Live[aria-pressed=false]"));
    assert_eq!(
        harness
            .catalog
            .get()
            .unwrap()
            .read()
            .server_preferences()
            .services,
        preset("Full Studio")
            .into_iter()
            .filter(|s| s != LIVE)
            .collect()
    );
    assert_eq!(
        harness.project.get().unwrap().read().server_url,
        "https://remote.example"
    );
    assert!(!exists(&doc, ".server-settings #local-server-start"));
    assert!(exists(&doc, "#local-server-start:not([disabled])"));
    assert!(exists(&doc, "#local-server-stop[disabled]"));
    assert!(exists(
        &doc,
        "#server-allow-network + .server-check[data-checked=false]"
    ));
    click(&mut doc, "#server-allow-network");
    assert!(exists(
        &doc,
        "#server-allow-network + .server-check[data-checked=true]"
    ));
    assert_eq!(
        serde_json::to_value(harness.catalog.get().unwrap().read().server_preferences()).unwrap()["allow_network"],
        true
    );
    press(&mut doc, Key::Character(" ".into()), Code::Space);
    assert_eq!(
        serde_json::to_value(harness.catalog.get().unwrap().read().server_preferences()).unwrap()["allow_network"],
        false
    );
    click(&mut doc, "#server-auto-start");
    assert!(
        harness
            .catalog
            .get()
            .unwrap()
            .read()
            .server_preferences()
            .start_with_client
    );
    press(&mut doc, Key::Character(" ".into()), Code::Space);
    assert!(
        !harness
            .catalog
            .get()
            .unwrap()
            .read()
            .server_preferences()
            .start_with_client
    );
    press(&mut doc, Key::Named(NamedKey::Tab), Code::Tab);
    press(&mut doc, Key::Character(" ".into()), Code::Space);
    assert!(
        harness
            .catalog
            .get()
            .unwrap()
            .read()
            .server_preferences()
            .keep_running_on_exit
    );
    let mut state = harness.state.get().unwrap();
    doc.vdom.in_scope(ScopeId::APP, || {
        state.process.set(Status {
            phase: Phase::Ready,
            pid: Some(42),
            ..Default::default()
        })
    });
    settle(&mut doc);
    assert!(exists(&doc, "#local-server-start[disabled]"));
    assert!(exists(&doc, "#local-server-stop:not([disabled])"));
    assert!(exists(&doc, "[aria-label='Local HTTP port'][disabled]"));
    focus(&mut doc, "#use-local-server");
    press(&mut doc, Key::Named(NamedKey::Enter), Code::Enter);
    assert_eq!(
        harness.project.get().unwrap().read().server_url,
        "http://127.0.0.1:21295"
    );
    doc.vdom.in_scope(ScopeId::APP, || {
        state.process.set(Status {
            phase: Phase::Starting,
            pid: Some(42),
            ..Default::default()
        });
        state.busy.set(true);
    });
    settle(&mut doc);
    assert!(exists(&doc, "#local-server-stop:not([disabled])"));
    assert!(exists(&doc, "#local-server-restart[disabled]"));
    assert!(exists(&doc, "#server-allow-network[disabled]"));
    doc.vdom.in_scope(ScopeId::APP, || {
        state.process.set(Status::default());
        state.busy.set(false);
        state.external.set(Some(ServerInfo {
            services: None,
            protocol_version: 1,
            version: "0.1.3".into(),
            process_id: 50,
            managed_instance: None,
            desktop_attached: false,
            http_address: "127.0.0.1:21295".parse().unwrap(),
            rtmp_address: "127.0.0.1:1935".parse().unwrap(),
        }));
    });
    settle(&mut doc);
    assert!(exists(&doc, "#local-server-start[disabled]"));
    assert!(exists(&doc, "#local-server-stop[disabled]"));
    assert!(exists(&doc, "#use-local-server:not([disabled])"));
}
#[test]
fn automatic_connection_does_not_replace_remote_or_unrelated_local_targets() {
    for url in [
        "https://remote.example",
        "http://127.0.0.1:22222",
        "http://localhost:21295/proxy",
        "https://localhost:21295",
    ] {
        let workspace = Workspace {
            server_url: url.into(),
            ..Default::default()
        };
        assert!(!local_target(&workspace, 21295), "{url}");
    }
    for url in [
        "http://localhost:21295",
        "http://127.0.0.1:21295",
        "http://[::1]:21295",
    ] {
        assert!(local_target(
            &Workspace {
                server_url: url.into(),
                ..Default::default()
            },
            21295
        ));
    }
}

#[test]
fn discovered_server_on_a_custom_port_connects_only_the_unchanged_local_workspace() {
    let mut workspace = Workspace {
        server_url: String::new(),
        ..Default::default()
    };
    let identity = (workspace.id.clone(), workspace.server_url.clone());
    assert_eq!(
        local_endpoint_if_current(&workspace, &identity, 22345).as_deref(),
        Some("http://127.0.0.1:22345")
    );
    workspace.server_url = "https://remote.example".into();
    assert!(local_endpoint_if_current(&workspace, &identity, 22345).is_none());
    workspace.server_url.clear();
    workspace.id.push_str("-switched");
    assert!(local_endpoint_if_current(&workspace, &identity, 22345).is_none());
}
