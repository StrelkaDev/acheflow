use crate::{
    localization::{tr, tr_text},
    project::Workspace,
    server_access::{self, AccessState},
    server_settings::ActionButton,
};
use acheflow_media_api::{
    access::Permission as P,
    control::ControlSnapshot,
    live::LiveStatus,
    server_workspace::{ProjectId, ProjectTarget, WorkspaceSummary},
    workspace::normalize_server_url,
};
use dioxus_native::prelude::*;
use serde::Deserialize;

#[component]
pub(super) fn ServerPicker(
    project: Signal<Workspace>,
    mut endpoint: Signal<String>,
    mut servers: Signal<Vec<String>>,
) -> Element {
    let mut address = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut adding_server = use_signal(|| false);
    let connect = use_callback(move |()| {
        if address.read().trim().is_empty() {
            return;
        }
        let result = normalize_server_url(&address()).and_then(|url| {
            server_access::validate_pairing_transport(&url)?;
            Ok(url)
        });
        match result {
            Ok(url) => {
                let local = crate::media::server_url(&project.read(), "").ok();
                if local.as_deref() == Some(url.as_str()) {
                    endpoint.set(String::new());
                } else {
                    if !servers.peek().contains(&url) {
                        servers.write().push(url.clone());
                    }
                    endpoint.set(url);
                }
                address.set(String::new());
                error.set(String::new());
                adding_server.set(false);
            }
            Err(message) => error.set(message),
        }
    });
    let mut options = vec![(String::new(), tr("Workspace server").to_owned())];
    options.extend(servers.read().iter().map(|url| (url.clone(), url.clone())));
    rsx! {
        section {class:"panel moderation-monitor-picker",
            div {class:"moderation-monitor-controls",
                crate::extension_panel::KeyedPanelSelect {
                    label:tr("Monitor server"), value:endpoint(), options,
                    onselect:move |value| endpoint.set(value),
                }
                ActionButton {
                    class:"moderation-monitor-toggle",
                    expanded:adding_server(),
                    onclick:move |_| adding_server.toggle(),
                    span {"aria-hidden":"true", if adding_server() {"−"} else {"+"}}
                    {tr("Add monitor server")}
                }
            }
            if adding_server() {
                div {class:"moderation-monitor-form","data-text-submit":"",
                    onsubmit: move |event| {
                        event.prevent_default();
                        connect.call(());
                    },
                    label {class:"field",span {{tr("Server address")}}
                        input {r#type:"text",required:true,value:address(),oninput:move |e| address.set(e.value())}
                    }
                    ActionButton {
                        disabled:address.read().trim().is_empty(),
                        onclick:move |_|connect.call(()),
                        {tr("Connect")}
                    }
                    if !error.read().is_empty() {
                        p {class:"form-help",role:"alert",{tr_text(error.read().as_str())}}
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn RemoteMonitor(
    endpoint: String,
    target: ProjectTarget,
    section: &'static str,
) -> Element {
    server_access::provide_monitor_session(format!("{endpoint}/api/access/session"));
    use_context_provider(|| server_access::HostedInterface(true));
    rsx! {MonitorAccess {endpoint, target, section}}
}

#[component]
fn MonitorAccess(endpoint: String, target: ProjectTarget, section: &'static str) -> Element {
    let access = use_context::<AccessState>();
    let session = access.session.read();
    let Some(session) = session.as_ref() else {
        return rsx! {
            if !access.error.read().is_empty() {
                p {role:"alert",{tr_text(access.error.read().as_str())}}
            }
            PairMonitor {endpoint}
        };
    };
    let media = session.device.permissions.contains(&P::StudioView);
    let interactive = [P::InteractiveView, P::InteractiveManage]
        .iter()
        .any(|permission| session.device.permissions.contains(permission));
    if !(if section == "Interactive" {
        interactive
    } else {
        media
    }) {
        return rsx! {p {role:"status",{tr("The selected server did not grant access to this view.")}}};
    }

    let identity = server_access::identity().unwrap_or_default();
    rsx! {
        ConnectedMonitor {
            key:"{identity}", endpoint, workspace_id:target.workspace_id, project_id:target.project_id, section,
            server_id:session.server_id.clone(), media, interactive,
        }
    }
}

#[component]
pub(super) fn PairMonitor(endpoint: String, expected_server: Option<String>) -> Element {
    let mut code = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let pair = use_callback(move |()| {
        if busy() || code().trim().is_empty() {
            return;
        }
        let endpoint = format!("{endpoint}/api/access/pair");
        let expected = expected_server.clone();
        let secret = code().trim().to_owned();
        code.set(String::new());
        error.set(String::new());
        busy.set(true);
        spawn(async move {
            let pairing = match expected {
                Some(id) => {
                    server_access::pair_device(&endpoint, secret, "Moderation".into(), Some(&id))
                        .await
                        .map(|_| ())
                }
                None => server_access::pair_monitor(&endpoint, secret, "Moderation".into()).await,
            };
            if let Err(message) = pairing {
                error.set(message);
            }
            busy.set(false);
        });
    });
    rsx! {
        form {class:"panel padded",
            onsubmit: move |event| {
                event.prevent_default();
                pair.call(());
            },
            p {class:"form-help",{tr("Use a device invitation from the selected server.")}}
            label {class:"field",span {{tr("Pairing code")}}
                input {r#type:"password",autocomplete:"off",required:true,value:code(),oninput:move |e| code.set(e.value())}
            }
            button {r#type:"button",onclick:move |_|pair.call(()),disabled:busy(),{tr("Pair device")}}
            if !error.read().is_empty() {
                p {role:"alert",{tr_text(error.read().as_str())}}
            }
        }
    }
}

#[derive(Deserialize)]
struct ReportedWorkspace {
    server_id: String,
    summary: Option<WorkspaceSummary>,
    view: Option<PreviewWorkspace>,
    workspace: Option<PreviewWorkspace>,
}

#[derive(Deserialize)]
struct PreviewWorkspace {
    id: String,
    project_id: ProjectId,
    sources: Vec<PreviewSource>,
}

#[derive(Deserialize)]
struct PreviewSource {
    id: u32,
    name: String,
    #[serde(default)]
    kind: acheflow_media_api::visual::SourceKind,
}

impl ReportedWorkspace {
    fn verify(&self, server: &str, workspace: &str) -> Result<ProjectTarget, String> {
        if self.server_id != server {
            return Err("The monitor server identity changed.".into());
        }
        let target = self
            .summary
            .as_ref()
            .filter(|summary| summary.id == workspace)
            .map(WorkspaceSummary::target)
            .ok_or("The selected server has a different active workspace.")?;
        if self
            .view
            .iter()
            .chain(&self.workspace)
            .any(|w| w.id != target.workspace_id || w.project_id != target.project_id)
        {
            return Err("The selected server has a different active project.".into());
        }
        Ok(target)
    }
}

struct RemoteStatus {
    live: Option<LiveStatus>,
    sources: Vec<PreviewSource>,
    control: Result<Option<ControlSnapshot>, String>,
}

async fn monitor_status(
    endpoint: &str,
    server_id: &str,
    target: &ProjectTarget,
    media: bool,
    interactive: bool,
) -> Result<RemoteStatus, String> {
    let workspace: ReportedWorkspace =
        server_access::get(&format!("{endpoint}/api/workspace")).await?;
    if workspace.verify(server_id, &target.workspace_id)? != *target {
        return Err("The selected server has a different active project.".into());
    }
    let (live, control) = futures_util::join!(
        async {
            if media {
                server_access::get::<LiveStatus>(&format!(
                    "{endpoint}/api/live/status?include_load=false"
                ))
                .await
                .map(Some)
            } else {
                Ok(None)
            }
        },
        async {
            if interactive || media {
                server_access::get::<ControlSnapshot>(&format!("{endpoint}/api/control/state"))
                    .await
                    .map(Some)
            } else {
                Ok(None)
            }
        },
    );
    let live = live?;
    let matches_target = |id: &Option<String>, project: &Option<ProjectId>| {
        id.as_ref() == Some(&target.workspace_id) && project.as_ref() == Some(&target.project_id)
    };
    if live
        .as_ref()
        .is_some_and(|state| !matches_target(&state.workspace_id, &state.project_id))
    {
        return Err("The selected server has a different active project.".into());
    }
    let control = control.and_then(|state| match state {
        Some(state) if matches_target(&state.workspace_id, &state.project_id) => Ok(Some(state)),
        Some(state) if state.workspace_id.is_some() || state.project_id.is_some() => {
            Err("The selected server has a different active project.".into())
        }
        _ => Ok(None),
    });
    let sources = workspace
        .view
        .or(workspace.workspace)
        .map(|view| view.sources)
        .unwrap_or_default();
    Ok(RemoteStatus {
        live,
        sources,
        control,
    })
}

#[component]
pub(super) fn ConnectedMonitor(
    endpoint: String,
    server_id: String,
    workspace_id: String,
    section: &'static str,
    media: bool,
    interactive: bool,
    #[props(default)] network: bool,
    project_id: Option<ProjectId>,
) -> Element {
    // Network discovery advertises workspaces. Pin the verified project before
    // opening any local account configuration or issuing control requests.
    let selection = use_resource(move || {
        let endpoint = endpoint.clone();
        let server_id = server_id.clone();
        let workspace_id = workspace_id.clone();
        let project_id = project_id.clone();
        async move {
            if let Some(project_id) = project_id {
                return Ok((
                    endpoint,
                    server_id,
                    ProjectTarget {
                        workspace_id,
                        project_id,
                    },
                ));
            }
            let state: ReportedWorkspace =
                server_access::get(&format!("{endpoint}/api/workspace")).await?;
            let target = state.verify(&server_id, &workspace_id)?;
            Ok::<_, String>((endpoint, server_id, target))
        }
    });
    let selected = selection.read();
    let (endpoint, server_id, target) = match &*selected {
        Some(Ok(selection)) => selection,
        Some(Err(message)) => return rsx! {p {role:"status",{tr_text(message)}}},
        None => return rsx! {p {role:"status",{tr("Checking the selected server…")}}},
    };
    rsx! {ProjectMonitor {endpoint:endpoint.clone(),server_id:server_id.clone(),target:target.clone(),section,media,interactive,network}}
}

#[component]
fn ProjectMonitor(
    endpoint: String,
    server_id: String,
    target: ProjectTarget,
    section: &'static str,
    media: bool,
    interactive: bool,
    network: bool,
) -> Element {
    let workspace_id = target.workspace_id.clone();
    let catalog = try_consume_context::<Signal<crate::workspaces::Catalog>>();
    let project = use_signal(|| {
        let saved = catalog
            .filter(|_| network)
            .and_then(|catalog| catalog.peek().moderation_project(&target, &endpoint));
        Workspace {
            id: workspace_id.clone(),
            project_id: target.project_id.clone(),
            server_url: endpoint.clone(),
            ..saved.unwrap_or_default()
        }
    });
    crate::interaction::use_chat_draft(project);
    crate::client_authorization::provide_accounts(project);
    let mut control = crate::control_client::use_control_state(project);
    let mut result = use_signal(|| None);
    let remote = endpoint.clone();
    let fetch_control =
        interactive || (network && server_access::section_allowed(&[P::ChatRead, P::ChatSend]));
    use_future(move || {
        let (endpoint, server_id, target) = (remote.clone(), server_id.clone(), target.clone());
        async move {
            loop {
                let status =
                    monitor_status(&endpoint, &server_id, &target, media, fetch_control).await;
                let status = status.map(
                    |RemoteStatus {
                         live,
                         sources,
                         control: state,
                     }| {
                        match state {
                            Ok(state) => {
                                control.state.set(state);
                                control.connection.set(None);
                            }
                            Err(message) => {
                                control.state.set(None);
                                control.connection.set(Some(message));
                            }
                        }
                        (live, sources)
                    },
                );
                if status.is_err() {
                    control.state.set(None);
                }
                result.set(Some(status));
                crate::scene_preview::pause(2000).await;
            }
        }
    });
    let content = (|| {
        let state = result.read();
        let (live, sources) = match &*state {
            Some(Ok(status)) => status,
            Some(Err(message)) => return rsx! {p {role:"status",{tr_text(message)}}},
            None => return rsx! {p {role:"status",{tr("Checking the selected server…")}}},
        };
        let relay = live.as_ref().is_some_and(|status| status.relay_active);
        match section {
            "Chat" if network => rsx! {
                if let Some(message) = control.connection.read().as_ref() {
                    p {role:"status",{tr_text(message)}}
                } else if control.state.read().is_some() {
                    super::network::Accounts {project}
                    crate::interaction::ChatPanel {}
                } else {
                    p {role:"status",{tr("No connected channel")}}
                }
            },
            "Event history" if network => rsx! {super::history::History {project}},
            "Preview" if relay => rsx! {
                crate::relay::monitor::MonitorSources {endpoint:format!("{endpoint}/api/relay/preview"),hide_chat:true,workspace_id:Some(workspace_id.clone())}
            },
            "Preview" => {
                let workspace = project.read();
                let targets = preview_targets(live.as_ref(), sources, &endpoint, &workspace.id);
                rsx! {super::LivePreviewTargets {targets}}
            }
            "Analytics" => rsx! {
                if control.state.read().is_some() {
                    crate::interaction::Audience {}
                } else if let Some(message) = control.connection.read().as_ref() {
                    p {role:"status",{tr_text(message)}}
                }
                if relay {
                    div {class:"page-heading",div {h1 {{tr("Analytics")}}p {{tr("Relay route statistics")}}}}
                    crate::relay::RouteMetrics {endpoint:format!("{endpoint}/api/relay/analytics?{}", workspace_query(&workspace_id))}
                } else {
                    crate::live::LiveCounters {state:live.clone(),running:live.as_ref().is_some_and(|s| !s.formats.is_empty())}
                }
            },
            "Interactive" => rsx! {
                if let Some(message) = control.connection.read().as_ref() {
                    p {role:"status",{tr_text(message)}}
                } else if control.state.read().is_some() {
                    crate::interaction::InteractivePage {relay_mode:relay,read_only:true}
                } else {
                    p {role:"status",{tr("No active interactions on the selected server.")}}
                }
            },
            _ => VNode::empty(),
        }
    })();
    if network {
        rsx! {super::ModerationBody {selected:section, {content}}}
    } else {
        content
    }
}

fn preview_targets(
    live: Option<&LiveStatus>,
    sources: &[PreviewSource],
    endpoint: &str,
    workspace_id: &str,
) -> Vec<(String, String, String)> {
    let Some(live) = live.filter(|live| live.workspace_id.as_deref() == Some(workspace_id)) else {
        return Vec::new();
    };
    let query = workspace_query(workspace_id);
    live.formats
        .iter()
        .map(|format| {
            let orientation = format.orientation.label();
            (
                format!("program:{orientation}"),
                crate::localization::trf("Program · {0}", &[&tr(orientation)]),
                format!(
                    "{endpoint}/api/live/preview/{}.jpg?{query}",
                    orientation.to_ascii_lowercase()
                ),
            )
        })
        .chain(
            sources
                .iter()
                .filter(|source| {
                    source.kind.is_video_input()
                        && live
                            .sources
                            .iter()
                            .any(|status| status.id == source.id && status.connected)
                })
                .map(|source| {
                    (
                        source.id.to_string(),
                        source.name.clone(),
                        format!("{endpoint}/api/live/source/{}?{query}", source.id),
                    )
                }),
        )
        .collect()
}

fn workspace_query(workspace_id: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("workspace", workspace_id)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_paired_server_with_the_active_workspace_can_be_monitored() {
        let mut remote = ReportedWorkspace {
            server_id: "peer".into(),
            summary: Some(WorkspaceSummary {
                project_id: Default::default(),
                id: "project-a".into(),
                name: String::new(),
            }),
            view: None,
            workspace: None,
        };
        assert!(remote.verify("peer", "project-a").is_ok());
        assert!(remote.verify("another-peer", "project-a").is_err());
        assert!(remote.verify("peer", "project-b").is_err());
        remote.view = Some(PreviewWorkspace {
            id: "project-a".into(),
            project_id: ProjectId::new(),
            sources: Vec::new(),
        });
        assert!(remote.verify("peer", "project-a").is_err());
        remote.summary = None;
        assert!(remote.verify("peer", "project-a").is_err());
    }
}
