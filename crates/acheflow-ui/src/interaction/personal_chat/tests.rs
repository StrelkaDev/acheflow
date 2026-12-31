use super::*;
use acheflow_media_api::access::{Device, Permission as P, Session, User};
use blitz_dom::{Document, DocumentConfig};
use dioxus_native::DioxusDocument;
use serde_json::json;
use std::{
    cell::Cell,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[derive(Default)]
struct Harness {
    endpoint: String,
    text: Cell<Option<Signal<String>>>,
    visible: Cell<Option<Signal<bool>>>,
    registered: bool,
    moderation: bool,
    client: Cell<Option<ControlClient>>,
}
fn app() -> Element {
    let h = use_context::<Rc<Harness>>();
    let registered = h.registered;
    let moderation = h.moderation;
    let endpoint = h.endpoint.clone();
    let project = use_signal(move || {
        let mut workspace = crate::project::Workspace {
            id: "workspace".into(),
            server_url: endpoint,
            ..Default::default()
        };
        if moderation {
            let config = workspace
                .client_extensions
                .entry("alpha".into())
                .or_default();
            config.enabled = true;
            config.config.insert("chat.delete".into(), "true".into());
            config.config.insert("user.timeout".into(), "true".into());
        }
        workspace
    });
    let access = server_access::AccessState {
        session: use_signal(move || {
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
                    permissions: if moderation {
                        [P::ChatRead, P::ChatDelete].into()
                    } else if registered {
                        [P::ChatSend, P::ServerChatSend].into()
                    } else {
                        [P::ChatSend].into()
                    },
                    expires_at_ms: u64::MAX,
                },
            })
        }),
        error: use_signal(String::new),
    };
    use_context_provider(|| access);
    let client = ControlClient {
        project,
        state: use_signal(move || {
            registered.then(|| acheflow_media_api::control::ControlSnapshot {
                workspace_id: Some("workspace".into()),
                chat_senders: vec![ChatSender {
                    target: "alpha:channel".into(),
                    account_id: "alternate".into(),
                    server_owned: true,
                    channel_label: None,
                    server_name: None,
                    sender: acheflow_media_api::control::ChatSenderRef {
                        client_id: "server-fixture".into(),
                        generation: 1,
                        connection_id: "selected".into(),
                        route: None,
                    },
                }],
                ..Default::default()
            })
        }),
        error: use_signal(|| None),
        connection: use_signal(|| None),
        extension_errors: use_signal(Default::default),
        busy: use_signal(|| false),
        sync_conflict: use_signal(|| false),
        request_generation: use_signal(|| 0),
    };
    use_context_provider(|| client);
    h.client.set(Some(client));
    let catalog = use_hook(|| {
        let mut catalog = ClientCatalog::default();
        let manifest=serde_json::from_value(json!({"id":"alpha","name":"Alpha","api_version":2,"module":"fixture.wasm","execution_side":"client","capabilities":["channel","http","delivery","secret_commit","storage"],"services":["https://provider.example"],"secret_fields":{"access_token":"/access_token"},"subscriptions":["chat.send","chat.delete","user.timeout"],"supported_actions":["chat.send","chat.delete","user.timeout"]})).unwrap();
        catalog.installed.insert(
            "alpha".into(),
            acheflow_client::catalog::Installed {
                manifest,
                module: include_bytes!("../../../../acheflow-server/tests/fixtures/domain.wasm")
                    .to_vec(),
                browser_auth: None,
            },
        );
        Rc::new(catalog)
    });
    use_context_provider(|| catalog.clone());
    let sessions = use_signal(|| {
        let installed = &catalog.installed["alpha"];
        let mut local = acheflow_client::local::LocalSession::new(
            installed.manifest.clone(),
            &installed.module,
            std::collections::BTreeMap::from([(
                "server_authorization_fixture".into(),
                "true".into(),
            )]),
        )
        .unwrap();
        local.bind_workspace("workspace").unwrap();
        local
            .set_secret("access_token", "device-only".into())
            .unwrap();
        local
            .step(
                json!({"type":"local_server_authorize"}),
                &json!({"browser":false}),
                100,
            )
            .unwrap();
        Sessions::from([(
            ("workspace".into(), h.endpoint.clone(), "alpha".into()),
            local,
        )])
    });
    use_context_provider(|| sessions);
    let draft = ChatDraft {
        text: use_signal(String::new),
        targets: use_signal(|| vec!["alpha:channel".into()]),
        sender: use_signal(String::new),
        queued: use_signal(|| false),
        personal_pending: use_signal(|| None),
    };
    use_context_provider(|| draft);
    h.text.set(Some(draft.text));
    let visible = use_signal(|| true);
    h.visible.set(Some(visible));
    let senders = client
        .state
        .read()
        .as_ref()
        .map(|state| state.chat_senders.clone())
        .unwrap_or_default();
    if moderation {
        return rsx! {MessageActions {
            channel:Channel{stream_id:None,player_url:None,extension_id:"alpha".into(),id:"channel".into(),label:"Example".into(),capabilities:vec!["chat.read".into()],constraints:Default::default()},
            target:ModerationTarget{cursor:1,message_id:"message".into(),user_id:"viewer".into()},
            author:"Viewer".to_string()
        }};
    }
    rsx! {if visible(){Composer{channels:vec![Channel{stream_id:None,player_url:None,extension_id:"alpha".into(),id:"channel".into(),label:"Read-only shared feed".into(),capabilities:vec!["chat.read".into()],constraints:Default::default()}],text:draft.text,senders}}}
}
fn settle(d: &mut DioxusDocument) {
    for _ in 0..40 {
        if !d.poll(None) {
            d.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("UI did not settle")
}
fn click(d: &mut DioxusDocument) {
    activate(d, ".personal-chat-compose button.primary");
}
fn activate(d: &mut DioxusDocument, selector: &str) {
    use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
    let id = d.inner.borrow().query_selector(selector).unwrap().unwrap();
    d.inner.borrow_mut().set_focus_to(id);
    let mut e = BlitzKeyEvent {
        key: Key::Named(NamedKey::Enter),
        code: Code::Enter,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: None,
    };
    d.handle_ui_event(UiEvent::KeyDown(e.clone()));
    e.state = KeyState::Released;
    d.handle_ui_event(UiEvent::KeyUp(e));
    settle(d);
}
#[tokio::test]
async fn moderation_menu_requires_both_grants_and_confirms_before_dispatch() {
    let h = Rc::new(Harness {
        moderation: true,
        ..Default::default()
    });
    let mut d = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(h.clone()),
        DocumentConfig::default(),
    );
    d.initial_build();
    settle(&mut d);
    let has = |doc: &DioxusDocument, selector: &str| {
        doc.inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .is_some()
    };
    activate(&mut d, ".chat-moderate");
    assert!(!has(&d, ".chat-timeout"));
    activate(&mut d, ".chat-delete");
    assert!(has(&d, ".chat-moderation .danger"));
    let mut project = h.client.get().unwrap().project;
    project
        .write()
        .client_extensions
        .get_mut("alpha")
        .unwrap()
        .config
        .remove("chat.delete");
    settle(&mut d);
    assert!(!has(&d, ".chat-moderate"));
    assert!(!has(&d, ".chat-moderation .danger"));
}

#[tokio::test]
async fn selected_sender_stays_unavailable_after_a_new_generation_arrives() {
    let h = Rc::new(Harness {
        registered: true,
        ..Default::default()
    });
    let mut document = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(h.clone()),
        DocumentConfig::default(),
    );
    document.initial_build();
    settle(&mut document);
    activate(&mut document, "button[aria-label='Sender']");
    assert!(
        document
            .inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("alternate")
    );
    // The local account is the first option. Choose the registered sender.
    activate(
        &mut document,
        ".extension-select-options button[role='option']:last-child",
    );
    h.text.get().unwrap().set("Keep this draft".into());
    settle(&mut document);
    let available = ".chat-compose-input input:not([disabled])";
    assert!(
        document
            .inner
            .borrow()
            .query_selector(available)
            .unwrap()
            .is_some()
    );
    h.client
        .get()
        .unwrap()
        .state
        .write()
        .as_mut()
        .unwrap()
        .chat_senders[0]
        .sender
        .generation = 2;
    settle(&mut document);
    assert!(
        document
            .inner
            .borrow()
            .query_selector(available)
            .unwrap()
            .is_none()
    );
    assert!(
        document
            .inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("Selected sender unavailable")
    );
    assert_eq!(h.text.get().unwrap()(), "Keep this draft");
}

#[tokio::test]
async fn device_sender_checks_server_permission_without_uploading_credentials_or_falling_back() {
    let requests = Arc::new(Mutex::new(Vec::<AuthorizeDirectAction>::new()));
    let captured = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let app = axum::Router::new().route(
            "/api/access/actions/authorize",
            axum::routing::post(
                move |axum::Json(request): axum::Json<AuthorizeDirectAction>| {
                    let captured = captured.clone();
                    async move {
                        captured.lock().unwrap().push(request);
                        axum::http::StatusCode::FORBIDDEN
                    }
                },
            ),
        );
        axum::serve(listener, app).await.unwrap();
    });
    let h = Rc::new(Harness {
        endpoint,
        ..Default::default()
    });
    let mut d = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(h.clone()),
        DocumentConfig::default(),
    );
    d.initial_build();
    settle(&mut d);
    h.text.get().unwrap().set("Hello".into());
    settle(&mut d);
    assert!(
        d.inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("verified-bot")
    );
    click(&mut d);
    let deadline = Instant::now() + Duration::from_secs(5);
    while requests.lock().unwrap().is_empty() {
        settle(&mut d);
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for _ in 0..5 {
        settle(&mut d);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.visible.get().unwrap().set(false);
    settle(&mut d);
    h.visible.get().unwrap().set(true);
    settle(&mut d);
    assert_eq!(h.text.get().unwrap().peek().as_str(), "Hello");
    assert_eq!(requests.lock().unwrap().len(), 1);
    let requests = requests.lock().unwrap();
    assert_eq!(requests[0].provider, "alpha");
    assert_eq!(requests[0].channel_id, "channel");
    task.abort();
}
