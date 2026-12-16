mod history;
mod remote;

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
    SECTIONS.into_iter().any(allowed)
}

#[component]
pub(crate) fn Moderation(project: Signal<Workspace>) -> Element {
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
            div {class:"live-pages",
                main {class:"tab-scroll active",
                    div {class:"live-content",
                        if matches!(selected, "Analytics" | "Preview" | "Interactive") {
                            remote::ServerPicker {project,endpoint,servers}
                        }
                        match selected {
                            "Analytics" | "Preview" | "Interactive" if !endpoint.read().is_empty() => rsx! {
                                remote::RemoteMonitor {key:"{endpoint}",endpoint:endpoint(), workspace_id:project.read().id.clone(),section:selected}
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
                        class:"studio-source-image separate-source-image",fit:true,
                    }
                } else {
                    p {class:"moderation-preview-empty form-help",role:"status",{tr("No active Live video sources.")}}
                }
            }
        }
    }
}
