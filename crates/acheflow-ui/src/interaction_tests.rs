//! The idle chat view stays usable for providers with read-only channels.
use crate::{control_client::ControlClient, project::Workspace};
use acheflow_media_api::control::ControlSnapshot;
use blitz_dom::{Document, DocumentConfig};
use dioxus_native::{DioxusDocument, prelude::*};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
struct Harness {
    initially_empty: bool,
    relay_tabs: bool,
    moderation: bool,
    live: Cell<Option<crate::live_client::LiveClient>>,
    client: Cell<Option<ControlClient>>,
}
fn app() -> Element {
    let harness = use_context::<Rc<Harness>>();
    use_context_provider(|| Rc::new(acheflow_client::catalog::ClientCatalog::bundled()));
    let project = use_signal(Workspace::default);
    crate::client_authorization::provide_accounts(project);
    let live = crate::live_client::use_live_client(project);
    crate::interaction::use_chat_draft(project);
    let initially_empty = harness.initially_empty;
    let relay_tabs = harness.relay_tabs;
    let client = ControlClient {
        project,
        state: use_signal(move || {
            Some(ControlSnapshot {
                project_id: Some(project.peek().project_id.clone()),
                workspace_id: Some(project.peek().id.clone()),
                channels: if initially_empty {
                    vec![]
                } else {
                    vec![acheflow_extension_api::integration::Channel {
                        stream_id: None,
                        player_url: None,
                        extension_id: "vklive".into(),
                        id: "channel".into(),
                        label: "Read-only channel".into(),
                        capabilities: vec!["chat.read".into()],
                        constraints: Default::default(),
                    }]
                },
                interactions: if relay_tabs {
                    use acheflow_extension_api::integration::{Interaction, SceneAction};
                    vec![
                        Interaction {
                            id: "fixture:wave".into(),
                            label: "Wave to chat".into(),
                            action: None,
                            enabled: true,
                        },
                        Interaction {
                            id: "fixture:rotate".into(),
                            label: "Rotate the scene".into(),
                            action: Some(SceneAction {
                                scene_id: 1,
                                object_id: 1,
                                rotation: [0., 45., 0.],
                            }),
                            enabled: true,
                        },
                    ]
                } else {
                    Vec::new()
                },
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
    harness.client.set(Some(client));
    harness.live.set(Some(live));
    let docked = live.chat_docked();
    let relay_tab = use_signal(|| crate::relay::RelayTab::Settings);
    rsx! {style{{include_str!("dashboard.css")}}div{class:if harness.moderation {"app dashboard"}else{"content"},
        if harness.moderation {
            div {class:"workspace",crate::moderation::Moderation {project}}
        } else if harness.relay_tabs {
            crate::relay::Relay {project,visible:true,tab:relay_tab}
        } else {
            crate::live::StandaloneChat{running:docked}
        }
        crate::dashboard::BroadcastChat{docked}
    }}
}
fn settle(doc: &mut DioxusDocument) {
    for _ in 0..30 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("chat view did not settle");
}

#[tokio::test]
async fn relay_docks_the_workspace_chat_and_preserves_read_only_access() {
    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let html = doc.inner.borrow().root_element().outer_html();
    assert!(html.contains("Read-only channel"));
    assert!(!html.contains("No connected channel"));
    assert!(
        doc.inner
            .borrow()
            .query_selector(".chat-compose input[disabled]")
            .unwrap()
            .is_some()
    );
    assert!(
        doc.inner
            .borrow()
            .query_selector(".chat-history")
            .unwrap()
            .is_some()
    );
    let mut live = harness.live.get().unwrap();
    live.status.set(Some(acheflow_media_api::live::LiveStatus {
        project_id: Some(live.project.peek().project_id.clone()),
        workspace_id: Some(live.project.peek().id.clone()),
        relay_active: true,
        ..Default::default()
    }));
    settle(&mut doc);
    assert!(
        doc.inner
            .borrow()
            .query_selector(".chat-docked-notice")
            .unwrap()
            .is_some()
    );
    assert!(exists(&doc, "aside.live-chat-sidebar .chat-history"));
    assert!(exists(
        &doc,
        "aside.live-chat-sidebar .chat-compose input[disabled]"
    ));
    assert!(
        doc.inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("Read-only channel")
    );
    live.status.write().as_mut().unwrap().relay_active = false;
    settle(&mut doc);
    assert!(
        doc.inner
            .borrow()
            .query_selector(".chat-history")
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn relay_tabs_reuse_chat_and_interactive_without_resetting_the_pages() {
    let harness = Rc::new(Harness {
        relay_tabs: true,
        ..Default::default()
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);

    let settings = "[data-relay-section=Settings].active";
    let interactive = "[data-relay-section=Interactive].active";
    let chat = "[data-relay-section=Chat].active .chat-history";
    let settings_node = doc
        .inner
        .borrow()
        .query_selector(settings)
        .unwrap()
        .unwrap();

    activate(
        &mut doc,
        "nav[aria-label='Relay sections'] button[aria-label=Chat]",
    );
    assert!(exists(&doc, chat));
    assert!(exists(
        &doc,
        "[data-relay-section=Chat].active .chat-compose input[disabled]"
    ));
    assert!(!exists(&doc, settings));

    activate(
        &mut doc,
        "nav[aria-label='Relay sections'] button[aria-label=Interactive]",
    );
    assert!(exists(&doc, interactive));
    let question = "[data-relay-section=Interactive] input[maxlength='500']";
    let question_node = doc
        .inner
        .borrow()
        .query_selector(question)
        .unwrap()
        .unwrap();
    doc.inner.borrow_mut().set_focus_to(question_node);
    doc.handle_ui_event(blitz_traits::events::UiEvent::Paste(
        "Relay poll draft".into(),
    ));
    settle(&mut doc);

    activate(
        &mut doc,
        "nav[aria-label='Relay sections'] button[aria-label=Settings]",
    );
    assert_eq!(
        doc.inner.borrow().query_selector(settings).unwrap(),
        Some(settings_node)
    );
    assert!(!exists(&doc, interactive));
    activate(
        &mut doc,
        "nav[aria-label='Relay sections'] button[aria-label=Interactive]",
    );
    assert!(exists(
        &doc,
        "[data-relay-section=Interactive].active input[value='Relay poll draft']"
    ));
    let html = doc.inner.borrow().root_element().outer_html();
    assert!(html.contains("Donations"));
    assert!(html.contains("Wave to chat"));
    assert!(!html.contains("Rotate the scene"));
    assert!(!html.contains("Bind to 45° Y rotation"));

    let mut live = harness.live.get().unwrap();
    live.status.set(Some(acheflow_media_api::live::LiveStatus {
        project_id: Some(live.project.peek().project_id.clone()),
        workspace_id: Some(live.project.peek().id.clone()),
        relay_active: true,
        ..Default::default()
    }));
    settle(&mut doc);
    activate(
        &mut doc,
        "nav[aria-label='Relay sections'] button[aria-label=Chat]",
    );
    assert!(exists(
        &doc,
        "[data-relay-section=Chat].active .chat-docked-notice"
    ));
    assert!(exists(&doc, "aside.live-chat-sidebar .chat-history"));
    assert!(!exists(&doc, chat));
}

fn activate(doc: &mut DioxusDocument, selector: &str) {
    use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
    let id = doc
        .inner
        .borrow()
        .query_selector(selector)
        .unwrap()
        .unwrap();
    doc.inner.borrow_mut().set_focus_to(id);
    let mut event = BlitzKeyEvent {
        key: Key::Named(NamedKey::Enter),
        code: Code::Enter,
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
fn exists(doc: &DioxusDocument, selector: &str) -> bool {
    doc.inner
        .borrow()
        .query_selector(selector)
        .unwrap()
        .is_some()
}
#[tokio::test]
async fn chat_targets_keep_one_explicit_recipient_and_never_redirect_after_disconnect() {
    use acheflow_extension_api::integration::Channel;
    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let mut client = harness.client.get().unwrap();
    let channel = |extension: &str, label: &str, send| Channel {
        stream_id: None,
        player_url: None,
        extension_id: extension.into(),
        id: "channel".into(),
        label: label.into(),
        capabilities: if send {
            vec!["chat.read".into(), "chat.send".into()]
        } else {
            vec!["chat.read".into()]
        },
        constraints: Default::default(),
    };
    {
        let mut state = client.state.write();
        let state = state.as_mut().unwrap();
        state.channels = vec![
            channel("twitch", "Twitch / example", true),
            channel("youtube", "YouTube / Example broadcast", true),
            channel("vklive", "VK Video Live / example", false),
        ];
        state.chat.entries = vec![chat_entry(1)];
    }
    settle(&mut doc);
    assert!(!exists(&doc, ".panel-heading select"));
    assert!(exists(&doc, ".chat-origin svg"));
    assert!(
        doc.inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("Example broadcast")
    );
    assert!(!exists(&doc, ".chat-targets button[disabled]"));
    assert!(exists(
        &doc,
        ".chat-targets button[aria-label] svg.chat-icon"
    ));
    assert!(exists(&doc, ".chat-targets button .chat-target-label"));
    activate(&mut doc, ".chat-targets button[aria-label^='Twitch']");
    activate(&mut doc, ".chat-targets button[aria-label^='YouTube']");
    assert!(exists(
        &doc,
        ".chat-targets button[aria-label^='Twitch'][aria-pressed='false']"
    ));
    assert!(exists(
        &doc,
        ".chat-targets button[aria-label^='YouTube'][aria-pressed='true']"
    ));
    if let Ok(path) = std::env::var("ACHEFLOW_CHAT_PREVIEW") {
        let html = doc.inner.borrow().root_element().outer_html();
        std::fs::write(path,format!("<!doctype html><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'><style>{}</style>{html}",include_str!("dashboard.css"))).unwrap();
    }
    client
        .state
        .write()
        .as_mut()
        .unwrap()
        .channels
        .retain(|c| c.extension_id == "vklive");
    settle(&mut doc);
    assert!(exists(&doc, ".chat-compose input[disabled]"));
    // An available read-only channel must never become a new implicit recipient.
    assert!(
        doc.inner
            .borrow()
            .root_element()
            .outer_html()
            .contains("selected channel disconnected")
    );
    activate(&mut doc, ".chat-targets button[aria-label^='VK']");
    assert!(exists(&doc, ".chat-targets button[aria-pressed='true']"));
}

#[tokio::test]
async fn a_single_channel_arriving_after_startup_is_selected_for_an_empty_draft() {
    let harness = Rc::new(Harness {
        initially_empty: true,
        ..Default::default()
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    assert!(!exists(&doc, ".chat-target[aria-pressed='true']"));
    let mut client = harness.client.get().unwrap();
    client.state.write().as_mut().unwrap().channels =
        vec![acheflow_extension_api::integration::Channel {
            stream_id: None,
            player_url: None,
            extension_id: "twitch".into(),
            id: "channel".into(),
            label: "Shared channel".into(),
            capabilities: vec!["chat.read".into()],
            constraints: Default::default(),
        }];
    settle(&mut doc);
    assert!(exists(
        &doc,
        ".chat-target[aria-label='Shared channel'][aria-pressed='true']"
    ));
}

#[tokio::test]
async fn moderation_moves_chat_between_sidebar_and_tab() {
    let harness = Rc::new(Harness {
        moderation: true,
        ..Default::default()
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let sidebar = ".moderation-body > aside .chat-history";
    let inline = ".moderation-body main .chat-history";
    assert!(exists(&doc, sidebar));
    activate(&mut doc, "nav.subnav button:nth-child(3)");
    assert!(!exists(&doc, sidebar));
    assert!(exists(&doc, inline));
    activate(&mut doc, "nav.subnav button:nth-child(2)");
    assert!(exists(&doc, sidebar));
    assert!(!exists(&doc, inline));
}

fn chat_entry(cursor: u64) -> acheflow_extension_api::interaction::ChatEntry {
    use acheflow_extension_api::interaction::{ChatEntry, ChatMessage};
    ChatEntry {
        cursor,
        message: ChatMessage {
            platform: "youtube".into(),
            channel_id: "channel".into(),
            message_id: cursor.to_string(),
            user_id: "viewer".into(),
            display_name: "Viewer".into(),
            text: "Hello from the live broadcast".into(),
            roles: vec![],
            occurred_at_ms: 1000,
        },
        deleted: false,
        merged_into: None,
        delivery: vec![],
    }
}

#[tokio::test]
async fn chat_follows_the_end_until_the_reader_scrolls_up() {
    let harness = Rc::new(Harness::default());
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let mut state = harness.client.get().unwrap().state;
    let position = |doc: &DioxusDocument| {
        let dom = doc.inner.borrow();
        let id = dom.query_selector(".chat-history").unwrap().unwrap();
        let node = dom.get_node(id).unwrap();
        (
            id,
            node.scroll_offset().y,
            f64::from(node.scroll_height() - node.client_height()),
        )
    };
    for count in [40, 50, 60, 70] {
        state.write().as_mut().unwrap().chat.entries = (1..=count).map(chat_entry).collect();
        settle(&mut doc);
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        settle(&mut doc);
        let (id, y, end) = position(&doc);
        assert!(end > 100.);
        if count == 60 {
            assert_eq!(y, 50.);
            doc.inner
                .borrow_mut()
                .scroll_to(id, 0., end, blitz_dom::ScrollBehavior::Instant);
        } else {
            assert!((end - y).abs() < 1., "offset {y}, end {end}");
        }
        if count == 50 {
            doc.inner
                .borrow_mut()
                .scroll_to(id, 0., 50., blitz_dom::ScrollBehavior::Instant);
        }
    }
}

#[tokio::test]
async fn phone_moderation_keeps_one_chat_during_sheet_toggles_and_rotation() {
    use blitz_traits::shell::Viewport;
    let harness = Rc::new(Harness {
        moderation: true,
        ..Default::default()
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(harness.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let mut state = harness.client.get().unwrap().state;
    state.write().as_mut().unwrap().chat.entries = (1..=60).map(chat_entry).collect();
    let size = |doc: &DioxusDocument, selector: &str| {
        let dom = doc.inner.borrow();
        dom.get_node(dom.query_selector(selector).unwrap().unwrap())
            .unwrap()
            .final_layout()
            .size
    };
    let resize = |doc: &mut DioxusDocument, w, h| {
        doc.inner
            .borrow_mut()
            .set_viewport(Viewport::new(w, h, 1., Default::default()));
        settle(doc);
    };
    let history = ".moderation-body .chat-history";
    let id = doc.inner.borrow().query_selector(history).unwrap().unwrap();
    for (w, h) in [(360, 800), (390, 844), (412, 915)] {
        resize(&mut doc, w, h);
        assert_eq!(size(&doc, ".live-pages").width, w as f32);
        assert_eq!(size(&doc, ".live-chat-sidebar").height, 46.);
        assert!(size(&doc, ".subnav").height <= 54.);
        let preview = size(&doc, ".live-pages");
        activate(&mut doc, ".sheet-handle");
        assert_eq!(size(&doc, ".live-pages"), preview);
        assert!(size(&doc, ".live-chat-sidebar").height > 400.);
        resize(&mut doc, h, w);
        assert!(size(&doc, ".live-pages").width < h as f32);
        assert_eq!(size(&doc, ".sheet-handle").height, 0.);
        resize(&mut doc, w, h);
        activate(&mut doc, ".sheet-handle");
        assert_eq!(
            doc.inner.borrow().query_selector(history).unwrap(),
            Some(id)
        );
    }
    activate(&mut doc, ".sheet-handle");
    let tick = || tokio::time::sleep(std::time::Duration::from_millis(120));
    tick().await;
    settle(&mut doc);
    let anchor = doc
        .inner
        .borrow()
        .query_selector(".chat-message:nth-child(12)")
        .unwrap()
        .unwrap();
    let top = |doc: &DioxusDocument| {
        let dom = doc.inner.borrow();
        f64::from(dom.get_node(anchor).unwrap().final_layout().location.y)
    };
    let offset = |doc: &DioxusDocument| doc.inner.borrow().get_node(id).unwrap().scroll_offset().y;
    let y = top(&doc) + 3.;
    doc.inner
        .borrow_mut()
        .scroll_to(id, 0., y, blitz_dom::ScrollBehavior::Instant);
    tick().await;
    settle(&mut doc);
    resize(&mut doc, 915, 412);
    tick().await;
    settle(&mut doc);
    assert!((offset(&doc) - top(&doc) - 3.).abs() < 1.);
    resize(&mut doc, 412, 915);
    tick().await;
    settle(&mut doc);
    activate(&mut doc, ".sheet-handle");
    state
        .write()
        .as_mut()
        .unwrap()
        .chat
        .entries
        .push(chat_entry(61));
    settle(&mut doc);
    activate(&mut doc, ".sheet-handle");
    tick().await;
    settle(&mut doc);
    assert!((offset(&doc) - y).abs() < 1.);
    activate(&mut doc, ".subnav button:nth-child(3)");
    assert!(!exists(&doc, ".live-chat-sidebar"));
    assert_eq!(size(&doc, ".chat-panel").width, 412.);
}
