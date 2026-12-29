use super::*;
use blitz_dom::{Document, DocumentConfig};
use blitz_traits::{
    events::{BlitzKeyEvent, KeyState, UiEvent},
    shell::Viewport,
};
use dioxus_native::DioxusDocument;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct NetworkTestState {
    section: &'static str,
    can_join: bool,
}

type TestNetwork = Rc<Cell<Option<Signal<NetworkTestState>>>>;

fn network_panel() -> Element {
    let mut active = use_signal(|| NetworkTestState {
        section: "Overview",
        can_join: false,
    });
    use_context::<TestNetwork>().set(Some(active));
    let current = use_hook(|| {
        serde_json::from_value::<ServerConnection>(serde_json::json!({
            "state": "standalone",
            "roster": {
                "coordinator_id": "local",
                "revision": 1,
                "members": [{
                    "id": "relay",
                    "name": "Backup relay",
                    "role": "relay"
                }],
                "anchors": {"relay": "https://relay.example"},
            },
            "can_connect": false,
            "message_support": [{
                "server_id": "relay",
                "support": {"versions": [1], "topics": []},
                "workspace": {"state": "active", "id": "project"},
                "valid_for_ms": 1000
            }]
        }))
        .unwrap()
    });
    let mut current = current.clone();
    if active().can_join {
        current.can_connect = true;
        current.roster.as_mut().unwrap().members.clear();
        current.roster.as_mut().unwrap().anchors.clear();
        current.message_support.clear();
    }
    rsx! {
        style {{include_str!("../../dashboard.css")}}
        NetworkContent {
            endpoint:"https://server.example/membership",
            local_id:"local",
            section:active().section,
            current,
            stale:false,
            onchanged: |_| {},
            ondevices: move |_| active.write().section = "Devices",
        }
    }
}

#[tokio::test]
async fn network_overview_cards_and_synchronization_show_distinct_controls() {
    let active = TestNetwork::default();
    let mut doc = DioxusDocument::new(
        VirtualDom::new(network_panel).with_root_context(active.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    settle(&mut doc);
    let mut active = active.get().unwrap();
    let content = |doc: &DioxusDocument, selector: &str| {
        let document = doc.inner.borrow();
        document
            .query_selector(selector)
            .unwrap()
            .and_then(|id| document.get_node(id))
            .map(|node| node.text_content())
    };
    let overview = content(&doc, ".network-topology").unwrap();
    assert!(overview.contains("Backup relay"));
    assert!(overview.contains("Anchor server"));
    assert!(overview.contains("Recently seen"));
    assert!(content(&doc, ".access-server-invite").is_none());
    assert!(content(&doc, ".access-connect-form").is_none());

    active.write().section = "Servers";
    settle(&mut doc);
    assert!(content(&doc, ".network-topology").is_none());
    assert!(
        content(&doc, ".network-server-grid")
            .unwrap()
            .contains("Backup relay")
    );
    assert!(content(&doc, ".access-anchor-toggle").is_some());
    assert!(content(&doc, ".access-server-invite").is_some());
    assert!(content(&doc, ".access-connect-form").is_none());

    active.write().section = "Synchronization";
    settle(&mut doc);
    assert!(content(&doc, ".network-server-grid").is_none());
    assert!(content(&doc, ".access-server-invite").is_none());
    let synchronization = content(&doc, ".network-card").unwrap();
    assert!(synchronization.contains("Workspace synchronization"));
    assert!(synchronization.contains("Active workspace groups"));

    active.set(NetworkTestState {
        section: "Servers",
        can_join: true,
    });
    settle(&mut doc);
    let join = content(&doc, ".access-connect-form").unwrap();
    assert!(join.contains("Join a coordinator"));
    assert!(join.contains("Network → Servers"));
    assert!(join.contains("One-time server invitation code"));

    active.write().section = "Devices";
    settle(&mut doc);
    assert!(content(&doc, ".access-connect-form").is_none());
}

fn server_panel() -> Element {
    let endpoint = "https://server.example/membership";
    rsx! {
        style {{include_str!("../../dashboard.css")}}
        section {class:"access-card access-servers-card",
            ServerDisclosure {label:"Supported server messages",
                div {class:"access-device-row", "Server message types"}
            }
            div {class:"access-device-row",
                anchors::AnchorSettings {
                    endpoint:Some(format!("{endpoint}/anchors/coordinator")),
                    saved:None,
                    onchanged: |_| {},
                }
            }
            MembershipControls {
                endpoint:Some(endpoint.to_owned()),
                role_endpoint:None,
                roster:None,
                onchanged: |_| {},
            }
        }
    }
}

fn settle(doc: &mut DioxusDocument) {
    for _ in 0..40 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("server panel did not settle");
}

fn activate(doc: &mut DioxusDocument, selector: &str) {
    let id = doc
        .inner
        .borrow()
        .query_selector(selector)
        .unwrap()
        .unwrap();
    doc.inner.borrow_mut().set_focus_to(id);
    doc.handle_ui_event(UiEvent::KeyDown(BlitzKeyEvent {
        key: Key::Character(" ".into()),
        code: Code::Space,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: None,
    }));
    settle(doc);
}

#[tokio::test]
async fn server_panel_controls_fit_and_activate_in_blitz() {
    let mut doc = DioxusDocument::new(
        VirtualDom::new(server_panel),
        DocumentConfig {
            font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                "../../../assets/DejaVuSans.woff2"
            ))),
            ..Default::default()
        },
    );
    doc.initial_build();
    for width in [320, 768, 1024, 1440] {
        doc.inner.borrow_mut().set_viewport(Viewport {
            window_size: (width, 800),
            ..Default::default()
        });
        settle(&mut doc);
        let document = doc.inner.borrow();
        for selector in [
            ".access-anchor-toggle",
            ".access-server-invite .extension-select-toggle",
            ".access-server-invite .primary",
        ] {
            let id = document.query_selector(selector).unwrap().unwrap();
            let node = document.get_node(id).unwrap();
            let left = node.absolute_position(0., 0.).x;
            let right = left + node.final_layout().size.width;
            assert!(
                left > 0. && right < width as f32,
                "{selector} spans {left}..{right} at width {width}"
            );
        }
    }

    let exists = |doc: &DioxusDocument, selector| {
        doc.inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .is_some()
    };
    assert!(exists(&doc, ".access-server-disclosure > div[hidden]"));
    activate(&mut doc, ".access-server-disclosure-toggle");
    assert!(exists(
        &doc,
        ".access-server-disclosure-toggle[aria-expanded='true']"
    ));
    assert!(!exists(&doc, ".access-server-disclosure > div[hidden]"));

    assert!(!exists(&doc, ".access-anchor input"));
    activate(&mut doc, ".access-anchor-toggle");
    assert!(exists(&doc, ".access-anchor-toggle[aria-pressed='true']"));
    assert!(exists(&doc, ".access-anchor input[type='url']"));
    assert!(exists(
        &doc,
        ".access-anchor button[type='submit'][disabled]"
    ));
    activate(&mut doc, ".access-anchor-toggle");
    assert!(!exists(&doc, ".access-anchor input"));
}

#[tokio::test]
async fn shared_scene_uses_studio_layers_without_editing_the_installed_project() {
    use crate::project::{Orientation, Workspace};
    type Drafts = Rc<Cell<Option<(Signal<Workspace>, Signal<Workspace>)>>>;
    fn editor() -> Element {
        let local = use_signal(|| {
            let mut workspace = Workspace::default();
            workspace.add_source();
            workspace.add_scene(Orientation::Horizontal);
            workspace
        });
        crate::live_client::use_live_client(local);
        crate::control_client::use_control_client(local);
        let draft = use_signal(|| local.peek().clone());
        consume_context::<Drafts>().set(Some((local, draft)));
        rsx! {
            style {{include_str!("../../dashboard.css")}}
            catalog::SharedScene {project:draft,scene_id:1,ondelete: |_| {}}
        }
    }
    let drafts = Drafts::default();
    let mut doc = DioxusDocument::new(
        VirtualDom::new(editor).with_root_context(drafts.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    doc.inner.borrow_mut().set_viewport(Viewport {
        window_size: (1024, 800),
        ..Default::default()
    });
    settle(&mut doc);
    let (local, draft) = drafts.get().unwrap();
    activate(&mut doc, ".add-scene-layer");
    assert_eq!(draft.peek().scenes[0].layers.len(), 1);
    assert!(local.peek().scenes[0].layers.is_empty());
    activate(&mut doc, ".scene-actions [role=group] button");
    assert!(draft.peek().scenes[0].layers.is_empty());
}
