use super::*;
use blitz_dom::{Document, DocumentConfig};
use blitz_traits::{
    events::{BlitzKeyEvent, KeyState, UiEvent},
    shell::Viewport,
};
use dioxus_native::DioxusDocument;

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
