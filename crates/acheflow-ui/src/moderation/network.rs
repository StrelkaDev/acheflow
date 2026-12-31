//! A network selection belongs to this view, never to the workspace editor.
use super::{SECTIONS, allowed, remote};
use crate::{
    localization::{tr, tr_text},
    project::Workspace,
    server_access::{self, AccessState},
    server_settings::ActionButton,
};
use acheflow_media_api::{
    access::{Permission as P, Session},
    project_events::ModerationWorkspace,
    workspace::normalize_server_url,
};
use dioxus_native::prelude::*;

pub(super) fn selected() -> Option<ModerationWorkspace> {
    try_consume_context::<Signal<Option<ModerationWorkspace>>>().and_then(|target| target())
}

pub(super) fn authorized() -> bool {
    try_consume_context::<AccessState>().is_some_and(|access| {
        access
            .session
            .read()
            .as_ref()
            .is_some_and(|session| ModerationWorkspace::can_discover(&session.device.permissions))
    })
}

fn trusted(address: &str) -> Result<String, String> {
    let endpoint = normalize_server_url(address)?;
    server_access::validate_pairing_transport(&endpoint)?;
    Ok(endpoint)
}

// Hosted clients normally use their own origin. A verified monitor must
// address its paired peer explicitly, including for writes and rechecks.
pub(crate) fn server_url(project: &Workspace, path: &str) -> Result<String, String> {
    match try_consume_context::<ModerationWorkspace>() {
        None => crate::media::server_url(project, path),
        Some(target) => monitor_url(&target, project, path),
    }
}

fn monitor_url(
    target: &ModerationWorkspace,
    project: &Workspace,
    path: &str,
) -> Result<String, String> {
    if project.id != target.workspace_id || project.server_url != target.endpoint {
        return Err("The selected server has a different active workspace.".into());
    }
    Ok(format!("{}{path}", trusted(&target.endpoint)?))
}

// A network switch drops the monitor's draft, credentials and scoped tasks.
// The ordinary project draft still outlives tab changes.
pub(crate) fn spawn_chat(task: impl Future<Output = ()> + 'static) {
    if try_consume_context::<ModerationWorkspace>().is_some() {
        spawn(task);
    } else {
        dioxus_core::spawn_forever(task);
    }
}

#[derive(Clone)]
struct DirectoryGrant {
    endpoint: Result<String, String>,
    session: Option<Session>,
    advertised: ModerationWorkspace,
}

impl DirectoryGrant {
    async fn verify(&self) -> Result<(), String> {
        let endpoint = self.endpoint.clone()?;
        let listing = format!("{endpoint}/api/moderation/workspaces");
        let identity = format!("{endpoint}/api/access/session");
        let (entries, session) = futures_util::try_join!(
            server_access::get::<Vec<ModerationWorkspace>>(&listing),
            server_access::get::<Session>(&identity),
        )?;
        if self.session.as_ref() != Some(&session) || !entries.contains(&self.advertised) {
            return Err("The selected server did not grant access to this view.".into());
        }
        Ok(())
    }
}

pub(crate) async fn recheck() -> Result<(), String> {
    if let Some(grant) = try_consume_context::<DirectoryGrant>() {
        let denied = || "The selected server did not grant access to this view.".to_owned();
        let target = try_consume_context::<ModerationWorkspace>().ok_or_else(denied)?;
        let access = try_consume_context::<AccessState>().ok_or_else(denied)?;
        let identity = format!("{}/api/access/session", trusted(&target.endpoint)?);
        let ((), peer) =
            futures_util::try_join!(grant.verify(), server_access::get::<Session>(&identity))?;
        let expected = grant.session.as_ref().ok_or_else(denied)?;
        let effective = effective_session(peer, expected, &target).ok_or_else(denied)?;
        if access.session.peek().as_ref() != Some(&effective) {
            return Err(denied());
        }
    }
    Ok(())
}

#[component]
pub(super) fn NetworkModeration(
    target: ModerationWorkspace,
    project: Signal<Workspace>,
) -> Element {
    let mut selection = use_context::<Signal<Option<ModerationWorkspace>>>();
    rsx! {
        div {class:"live-root",
            div {class:"panel moderation-monitor-picker",
                div {class:"moderation-monitor-controls",
                    strong {"{target.name} · {target.workspace_id}"}
                    ActionButton {class:"moderation-return",
                        onclick:move |_|selection.set(None),{tr("Return to workspace moderation")}
                    }
                }
            }
            NetworkConnection {target, project}
        }
    }
}

#[component]
fn NetworkConnection(target: ModerationWorkspace, project: Signal<Workspace>) -> Element {
    let directory = use_context::<AccessState>();
    let grant = use_context_provider(|| DirectoryGrant {
        endpoint: crate::media::server_url(&project.peek(), ""),
        session: directory.session.peek().clone(),
        advertised: target.clone(),
    });
    let mut confirmed = use_signal(|| None);
    use_future(move || {
        let grant = grant.clone();
        async move {
            loop {
                let result = grant.verify().await;
                if confirmed.peek().as_ref() != Some(&result) {
                    confirmed.set(Some(result));
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });
    let mut address = use_signal(|| target.endpoint.clone());
    let mut endpoint = use_signal(|| trusted(&target.endpoint).ok());
    let mut error = use_signal(String::new);
    let Some(directory_session) = (directory.session)() else {
        return VNode::empty();
    };
    match confirmed() {
        None => return rsx! {p {role:"status",{tr("Checking network access…")}}},
        Some(Err(message)) => return rsx! {p {role:"alert",{tr_text(message)}}},
        Some(Ok(())) => {}
    }
    let Some(selected_endpoint) = endpoint() else {
        return rsx! {
            section {class:"panel padded",
                label {class:"field",span {{tr("Server address")}}
                    input {r#type:"text",required:true,value:address(),oninput:move |event|address.set(event.value())}
                }
                ActionButton {disabled:address.read().trim().is_empty(),
                    onclick:move |_|match trusted(&address()) {
                        Ok(url) => endpoint.set(Some(url)),
                        Err(message) => error.set(message),
                    },
                    {tr("Connect")}
                }
                if !error.read().is_empty() {p {role:"alert",{tr_text(error())}}}
            }
        };
    };
    let manual = target.endpoint.is_empty();
    let target = ModerationWorkspace {
        endpoint: selected_endpoint,
        ..target
    };
    rsx! {
        div {class:"moderation-monitor-controls",
            span {class:"form-help","{target.endpoint}"}
            if manual {
                ActionButton {onclick:move |_|endpoint.set(None),{tr("Disconnect")}}
            }
        }
        PairedMonitor {target, directory_session}
    }
}

#[component]
fn PairedMonitor(target: ModerationWorkspace, directory_session: Session) -> Element {
    server_access::provide_monitor_session(format!("{}/api/access/session", target.endpoint));
    use_context_provider(|| server_access::HostedInterface(true));
    rsx! { MonitorGrant {target, directory_session} }
}

fn effective_session(
    mut peer: Session,
    directory: &Session,
    target: &ModerationWorkspace,
) -> Option<Session> {
    if peer.server_id != target.server_id
        || !ModerationWorkspace::can_discover(&directory.device.permissions)
    {
        return None;
    }
    peer.device
        .permissions
        .retain(|p| directory.device.permissions.contains(p));
    Some(peer)
}

#[component]
fn MonitorGrant(target: ModerationWorkspace, directory_session: Session) -> Element {
    let access = use_context::<AccessState>();
    let Some(peer) = (access.session)() else {
        return rsx! {
            if !access.error.read().is_empty() {
                p {role:"alert",{tr_text(access.error.read().as_str())}}
            }
            remote::PairMonitor {endpoint:target.endpoint, expected_server:target.server_id}
        };
    };
    let Some(session) = effective_session(peer, &directory_session, &target) else {
        return rsx! {p {role:"alert",{tr("The monitor server identity changed.")}}};
    };
    let identity = serde_json::to_string(&(&session, &directory_session)).unwrap_or_default();
    rsx! { NetworkTabs {key:"{identity}", session, target} }
}

#[component]
fn NetworkTabs(session: Session, target: ModerationWorkspace) -> Element {
    let mut tab = use_signal(|| "Chat");
    let session = use_signal(|| Some(session));
    let error = use_signal(String::new);
    use_context_provider(|| AccessState { session, error });
    use_context_provider(|| target.clone());
    let tabs = SECTIONS
        .into_iter()
        .filter(|section| allowed(section))
        .collect::<Vec<_>>();
    let Some(selected) = tabs
        .iter()
        .copied()
        .find(|&section| section == tab())
        .or_else(|| tabs.first().copied())
    else {
        return rsx! {p {role:"status",{tr("The selected server did not grant access to this view.")}}};
    };
    let media = server_access::allows(P::StudioView);
    let interactive = allowed("Interactive");
    rsx! {
        div {class:"live-root",
            nav {class:"subnav","aria-label":tr("Moderation"),
                for &option in &tabs {
                    ActionButton {pressed:Some(option==selected),class:if option==selected {"selected"} else {""},
                        onclick:move |_|tab.set(option),{tr(option)}}
                }
            }
            remote::ConnectedMonitor {key:"{selected}",endpoint:target.endpoint,workspace_id:target.workspace_id,
                server_id:target.server_id,section:selected,media,interactive,network:true}
        }
    }
}

#[component]
pub(super) fn Accounts(project: Signal<Workspace>) -> Element {
    let catalog = use_context::<std::rc::Rc<acheflow_client::catalog::ClientCatalog>>();
    let saved = project.read();
    rsx! {
        for (id, settings) in &saved.client_extensions {
            if settings.enabled && let Some(installed) = catalog.installed.get(id)
                && installed.manifest.chat_presentation.is_some() {
                crate::client_authorization::ClientAuthorization {
                    key:"{id}", id:id.clone(), name:installed.manifest.name.clone()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_media_api::access::{Device, User};

    fn session(id: &str, permissions: &[P]) -> Session {
        Session {
            project_id: "a".repeat(64).try_into().unwrap(),
            server_id: id.into(),
            user: User {
                id: "user".into(),
                name: "User".into(),
            },
            device: Device {
                id: "device".into(),
                user_id: "user".into(),
                name: "Device".into(),
                expires_at_ms: u64::MAX,
                permissions: permissions.iter().copied().collect(),
            },
        }
    }

    fn target() -> ModerationWorkspace {
        ModerationWorkspace {
            name: "Peer".into(),
            endpoint: "https://peer.example/proxy".into(),
            workspace_id: "alpha".into(),
            server_id: "peer".into(),
        }
    }

    fn moderation_app() -> Element {
        let project = use_signal(|| Workspace {
            id: "local".into(),
            server_url: "invalid address".into(),
            ..Workspace::default()
        });
        let choice = use_signal(|| Some(target()));
        use_context_provider(|| choice);
        let session = use_signal(|| Some(session("coordinator", &[P::ChatRead, P::ChatDelete])));
        let error = use_signal(String::new);
        use_context_provider(|| AccessState { session, error });
        use_context_provider(|| server_access::HostedInterface(true));
        use_context_provider(|| {
            std::rc::Rc::new(acheflow_client::catalog::ClientCatalog::default())
        });
        crate::live_client::use_live_client(project);
        crate::control_client::use_control_state(project);
        crate::interaction::use_chat_draft(project);
        rsx! {super::super::Moderation {project}}
    }

    #[tokio::test]
    async fn network_moderation_returns_to_local_chat_even_when_the_directory_is_offline() {
        use blitz_dom::{Document, DocumentConfig};
        use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
        use dioxus_native::DioxusDocument;
        let mut doc =
            DioxusDocument::new(VirtualDom::new(moderation_app), DocumentConfig::default());
        doc.initial_build();
        let settle = |doc: &mut DioxusDocument| {
            for _ in 0..50 {
                if !doc.poll(None) {
                    doc.inner.borrow_mut().resolve(0.);
                    return;
                }
            }
            panic!("moderation did not settle");
        };
        settle(&mut doc);
        let button = doc
            .inner
            .borrow()
            .query_selector(".moderation-return")
            .unwrap()
            .unwrap();
        assert!(
            doc.inner
                .borrow()
                .query_selector(".chat-panel")
                .unwrap()
                .is_none()
        );
        doc.inner.borrow_mut().set_focus_to(button);
        doc.handle_ui_event(UiEvent::KeyDown(BlitzKeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: Code::Enter,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        }));
        settle(&mut doc);
        assert!(
            doc.inner
                .borrow()
                .query_selector(".moderation-return")
                .unwrap()
                .is_none()
        );
        assert!(
            doc.inner
                .borrow()
                .query_selector(".chat-panel")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn network_moderation_needs_both_sessions_and_the_advertised_identity() {
        let target = target();
        let directory = session("coordinator", &[P::ChatRead, P::ChatDelete, P::ChatSend]);
        let peer = session("peer", &[P::ChatRead, P::ChatDelete, P::UserTimeout]);
        let result = effective_session(peer.clone(), &directory, &target).unwrap();
        assert_eq!(
            result.device.permissions,
            [P::ChatRead, P::ChatDelete].into()
        );
        assert_eq!(result.server_id, "peer");
        assert!(effective_session(directory.clone(), &directory, &target).is_none());
        assert!(
            effective_session(peer, &session("coordinator", &[P::ChatRead]), &target).is_none()
        );
    }

    #[test]
    fn network_moderation_never_uses_another_project_or_the_hosted_origin() {
        let target = target();
        let mut project = Workspace {
            id: target.workspace_id.clone(),
            server_url: target.endpoint.clone(),
            ..Default::default()
        };
        let path = "/api/access/actions/authorize";
        assert_eq!(
            monitor_url(&target, &project, path).unwrap(),
            "https://peer.example/proxy/api/access/actions/authorize"
        );
        project.id = "beta".into();
        assert!(monitor_url(&target, &project, path).is_err());
        project.id = "alpha".into();
        project.server_url = "https://coordinator.example".into();
        assert!(monitor_url(&target, &project, path).is_err());
        assert!(trusted("http://peer.example").is_err());
    }

    #[tokio::test]
    async fn network_moderation_rechecks_the_exact_advertisement_before_dispatch() {
        use axum::{Json, Router, routing::get};
        let app = Router::new()
            .route(
                "/api/moderation/workspaces",
                get(|| async { Json(vec![target()]) }),
            )
            .route(
                "/api/access/session",
                get(|| async { Json(session("directory", &[P::InteractiveManage])) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut grant = DirectoryGrant {
            endpoint: Ok(format!("http://{}", listener.local_addr().unwrap())),
            session: Some(session("directory", &[P::InteractiveManage])),
            advertised: target(),
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        grant.verify().await.unwrap();
        grant.advertised.workspace_id = "beta".into();
        assert!(grant.verify().await.is_err());
        grant.advertised = target();
        grant.advertised.endpoint = "https://other.example".into();
        assert!(grant.verify().await.is_err());
        grant.advertised = target();
        grant.session.as_mut().unwrap().device.id = "other".into();
        assert!(grant.verify().await.is_err());
        server.abort();
    }
}
