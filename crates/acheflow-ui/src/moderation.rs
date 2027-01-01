mod history;
mod network;
mod remote;
pub(crate) use network::{recheck, server_url, spawn_chat};

use crate::{
    live_client::LiveClient,
    localization::{tr, trf},
    project::Workspace,
    server_access::section_allowed,
    server_settings::ActionButton,
};
use acheflow_media_api::access::Permission as P;
use dioxus_native::prelude::*;

const SECTIONS: [&str; 5] = [
    "Analytics",
    "Preview",
    "Chat",
    "Interactive",
    "Event history",
];

fn allowed(section: &str) -> bool {
    match section {
        "Analytics" | "Preview" => section_allowed(&[P::StudioView]),
        "Chat" | "Interactive" => crate::live::section_allowed(section),
        "Event history" => section_allowed(&[
            P::InteractiveView,
            P::InteractiveManage,
            P::ChatRead,
            P::TeamChatRead,
            P::TeamChatSend,
        ]),
        _ => false,
    }
}

pub(crate) fn available() -> bool {
    if network::selected().is_some() {
        return network::authorized();
    }
    SECTIONS.into_iter().any(allowed)
}

#[component]
pub(crate) fn Moderation(project: Signal<Workspace>) -> Element {
    if let Some(target) = network::selected() {
        if !network::authorized() {
            return rsx! {p {role:"status",{tr("The selected server did not grant access to this view.")}}};
        }
        return rsx! {
            network::NetworkModeration {
                key:"{target.server_id}/{target.workspace_id}/{target.endpoint}", target, project
            }
        };
    }
    let workspace = project.read();
    rsx! {ModerationPages {key:"{workspace.id}/{workspace.server_url}",project}}
}

#[component]
fn ModerationPages(project: Signal<Workspace>) -> Element {
    let live = use_context::<LiveClient>();
    let relay = live.relay_active();
    let mut tab = use_signal(|| "Preview");
    let endpoint = use_signal(String::new);
    let servers = use_signal(Vec::<String>::new);
    let tabs = SECTIONS
        .into_iter()
        .filter(|tab| allowed(tab))
        .collect::<Vec<_>>();
    let selected = if tabs.contains(&tab()) {
        tab()
    } else {
        tabs.first().copied().unwrap_or_default()
    };
    rsx! {
        div {class:"live-root",
            nav {class:"subnav","aria-label":tr("Moderation"),
                for &option in &tabs {
                    ActionButton {pressed:Some(option==selected),class:if option==selected {"selected"} else {""},
                        onclick:move |_|tab.set(option),{tr(option)}}
                }
            }
            ModerationBody {selected,
                if matches!(selected, "Analytics" | "Preview" | "Interactive") {
                    remote::ServerPicker {project,endpoint,servers}
                }
                match selected {
                    "Analytics" | "Preview" | "Interactive" if !endpoint.read().is_empty() => rsx! {
                        remote::RemoteMonitor {key:"{endpoint}/{project.read().id}/{project.read().project_id}",endpoint:endpoint(), target:project.read().target(),section:selected}
                    },
                    "Analytics" if relay => rsx! {crate::relay::RelayAnalytics {project}},
                    "Analytics" => rsx! {crate::live::Analytics {hide_notice:true}},
                    "Preview" if relay => rsx! {crate::relay::monitor::Monitor {project,hide_chat:true}},
                    "Preview" => rsx! {LivePreview {key:"{project.read().id}-{project.read().server_url}",project}},
                    "Chat" => rsx! {crate::interaction::ChatPanel {}},
                    "Interactive" => rsx! {crate::interaction::InteractivePage {key:"{project.read().id}",relay_mode:relay}},
                    "Event history" => rsx! {history::History {key:"{project.read().id}-{project.read().server_url}",project}},
                    _ => VNode::empty(),
                }
            }
        }
    }
}

#[component]
fn ModerationBody(selected: &'static str, children: Element) -> Element {
    let docked = selected != "Chat" && allowed("Chat");
    let mut expanded = use_signal(|| false);
    let mut start = use_signal(|| None::<f64>);
    let mut swiped = use_signal(|| false);
    rsx! {
        div {class:if !docked {"moderation-body"}else if expanded() {"moderation-body has-sheet sheet-open"}else{"moderation-body has-sheet"},
            onpointermove:move |e|{
                if let Some(y)=*start.peek() {
                    let delta=e.client_coordinates().y-y;
                    if delta.abs()>=24. && !*swiped.peek() {
                        swiped.set(true);
                        expanded.set(delta<0.);
                    }
                }
            },
            onpointerup:move |_|start.set(None),
            onpointercancel:move |_|start.set(None),
            div {class:"live-pages",
                main {class:"tab-scroll active",
                    div {class:if selected == "Preview" {"live-content moderation-preview-page"} else if selected=="Chat" {"live-content full-chat"} else {"live-content"}, {children}}
                }
            }
            if docked {
                aside {class:"live-chat-sidebar","aria-label":tr("Broadcast chat"),
                    div {class:"sheet-grip",
                        onpointerdown:move |e|{swiped.set(false);start.set(Some(e.client_coordinates().y));},
                        ActionButton {class:"sheet-handle",expanded:expanded(),
                        onclick:move |_|{if !*swiped.peek(){expanded.toggle();}swiped.set(false);},
                        {tr("Chat")} if expanded() {"  ▾"}else{"  ▴"}
                        }
                    }
                    crate::interaction::ChatPanel {}
                }
            }
        }
    }
}

#[component]
fn LivePreview(project: Signal<Workspace>) -> Element {
    let client = use_context::<LiveClient>();
    let workspace = project.read();
    let status = client.status.read();
    let mut targets = Vec::new();
    if let Some(status) = status.as_ref().filter(|status| {
        !client.status_unconfirmed()
            && status.workspace_id.as_deref() == Some(workspace.id.as_str())
    }) {
        for format in &status.formats {
            let orientation = format.orientation.label();
            targets.push((
                format!("program:{orientation}"),
                trf("Program · {0}", &[&tr(orientation)]),
                format!("/api/live/preview/{}.jpg", orientation.to_ascii_lowercase()),
            ));
        }
        for source in &workspace.sources {
            if source.kind.is_video_input()
                && status
                    .sources
                    .iter()
                    .any(|input| input.id == source.id && input.connected)
            {
                targets.push((
                    source.id.to_string(),
                    source.name.clone(),
                    format!("/api/live/source/{}", source.id),
                ));
            }
        }
    }

    for (_, _, path) in &mut targets {
        *path = client.preview(path);
    }
    rsx! {LivePreviewTargets {targets}}
}

#[component]
fn LivePreviewTargets(targets: Vec<(String, String, String)>) -> Element {
    let mut selected = use_signal(String::new);
    let active = targets
        .iter()
        .find(|(key, _, _)| *key == selected())
        .or_else(|| targets.first());
    let mut options = targets
        .iter()
        .map(|(key, label, _)| (key.clone(), label.clone()))
        .collect::<Vec<_>>();
    if options.is_empty() {
        options.push((String::new(), tr("Local preview").to_owned()));
    }
    rsx! {
        section {class:"panel moderation-preview",
            div {class:"panel-heading",h2 {{tr("Preview")}}}
            crate::platform_preview::PreviewSource {
                options,local_value:active.map(|(key, _, _)|key.clone()).unwrap_or_default(),
                onlocal:move |key:String| selected.set(key),
                if let Some((_, _, path)) = active {
                    crate::video_preview::VideoPreview {
                        key:"{path}",url:path.clone(),
                        fit:true,
                    }
                } else {
                    p {class:"moderation-preview-empty form-help",role:"status",{tr("No active Live video sources.")}}
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn preview_uses_space_left_after_controls() {
    use blitz_dom::DocumentConfig;
    use dioxus_native::DioxusDocument;

    fn fixture() -> Element {
        rsx! {
            style {{include_str!("dashboard.css")}}
            div {style:"width:500px; height:600px;",
                div {class:"live-content moderation-preview-page",style:"padding:0;",
                    div {style:"height:80px;"}
                    section {class:"panel moderation-preview",
                        div {class:"video-preview-wrapper",
                            object {class:"live-preview"}
                        }
                    }
                }
                div {class:"live-content moderation-preview-page",style:"padding:0;",
                    div {class:"relay-monitor single-preview",
                        section {class:"panel relay-monitor-preview",
                            div {class:"padded",style:"padding:10px;",
                                div {class:"platform-preview",
                                    div {class:"platform-preview-frame"}
                                    a {style:"height:20px;","Player"}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut doc = DioxusDocument::new(VirtualDom::new(fixture), DocumentConfig::default());
    doc.initial_build();
    let mut inner = doc.inner.borrow_mut();
    inner.resolve(0.);
    let size = |selector| {
        let id = inner.query_selector(selector).unwrap().unwrap();
        inner.get_node(id).unwrap().final_layout().size
    };
    let panel = size(".moderation-preview");
    assert_eq!(size(".live-preview").height, panel.height - 2.);
    assert_eq!(
        size(".platform-preview-frame").height,
        600. - 2. - 20. - 36.
    );
    assert_eq!(panel.height, 520.);
}

pub(crate) fn network_selected() -> bool {
    network::selected().is_some()
}
