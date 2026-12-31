use super::*;
use crate::{server_access, workspace_sync::WorkspaceSync};
use acheflow_media_api::{
    project_events::ModerationWorkspace,
    server_membership::{ServerConnection, ServerConnectionState},
    server_workspace::{WorkspaceState, WorkspaceSummary},
};

type Target = Signal<Option<ModerationWorkspace>>;

#[derive(Clone, PartialEq)]
struct Project {
    endpoint: String,
    server: String,
    summary: WorkspaceSummary,
}

const CHANGED: &str = "The network project changed. Reopen the workspace list.";
const DENIED: &str = "Check your device access under Network → Devices.";

impl Project {
    fn verify(&self, state: &WorkspaceState) -> Result<(), String> {
        if state.server_id != self.server
            || state.summary.as_ref().map(|s| s.target()) != Some(self.summary.target())
            || state
                .workspace
                .as_ref()
                .or(state.view.as_ref())
                .is_none_or(|w| {
                    !self.summary.target().matches(w) || w.edit_revision != state.revision
                })
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    async fn load(&self) -> Result<WorkspaceState, String> {
        let state = snapshot(&self.endpoint, &self.server, Some(&self.summary)).await?;
        self.verify(&state)?;
        Ok(state)
    }
}

async fn snapshot(
    endpoint: &str,
    server: &str,
    selection: Option<&WorkspaceSummary>,
) -> Result<WorkspaceState, String> {
    server_access::validate_pairing_transport(endpoint)?;
    let session_url = format!("{endpoint}/api/access/session");
    let session = server_access::get_session(&session_url)
        .await
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    if session.server_id != server {
        return Err(CHANGED.into());
    }
    let mut url = reqwest::Url::parse(&format!("{endpoint}/api/workspace")).map_err(|_| CHANGED)?;
    if let Some(selected) = selection {
        url.query_pairs_mut()
            .append_pair("workspace_id", &selected.id)
            .append_pair("project_id", selected.project_id.as_str());
    }
    let state: WorkspaceState = server_access::get(url.as_str()).await?;
    state.validate_identity().map_err(|_| CHANGED)?;
    if state.server_id != server {
        return Err(CHANGED.into());
    }
    Ok(state)
}

#[derive(Default, Clone, PartialEq)]
struct Listing {
    projects: Vec<Project>,
    moderation: Vec<ModerationWorkspace>,
    warning: Option<String>,
}

async fn discover(
    endpoint: String,
    server: String,
    admin: bool,
    known: Vec<(String, String)>,
) -> Listing {
    use futures_util::{StreamExt, stream};
    let mut list = Listing::default();
    let mut nodes = vec![(endpoint.clone(), server)];
    if admin
        && crate::media::can_choose_server()
        && let Ok(connection) = server_access::get::<ServerConnection>(&format!(
            "{endpoint}/api/server-membership/connection"
        ))
        .await
        && connection.state == ServerConnectionState::Connected
        && let (Some(url), Some(roster)) = (connection.coordinator_url, connection.roster)
        && let Ok(url) = acheflow_media_api::workspace::normalize_server_url(&url)
        && url.starts_with("https://")
        && url != endpoint
    {
        server_access::restore_session(format!("{url}/api/access/session")).await;
        nodes.push((url, roster.coordinator_id));
    }
    list.moderation = server_access::get(&format!("{endpoint}/api/moderation/workspaces"))
        .await
        .unwrap_or_default();
    // Only query previously paired endpoints in the current network. An
    // advertised address alone is not permission to probe another host.
    let direct = nodes.len();
    if crate::media::can_choose_server() {
        for (address, id) in known {
            if !nodes.iter().any(|(url, _)| url == &address)
                && list.moderation.iter().any(|item| item.server_id == id)
            {
                nodes.push((address, id));
            }
        }
    }
    let snapshots = stream::iter(nodes)
        .map(|(url, server)| async move {
            let result = snapshot(&url, &server, None).await;
            (url, server, result)
        })
        .buffered(4);
    let mut snapshots = snapshots.enumerate();
    while let Some((index, (url, server, result))) = snapshots.next().await {
        match result {
            Ok(state) => {
                if let Some(summary) = state.summary.clone() {
                    let entry = Project {
                        endpoint: url,
                        server,
                        summary,
                    };
                    if entry.verify(&state).is_ok()
                        && (index < direct
                            || list.moderation.iter().any(|item| {
                                item.server_id == entry.server
                                    && item.workspace_id == entry.summary.id
                            }))
                    {
                        list.projects.push(entry);
                    }
                }
            }
            Err(error) => list.warning = Some(error),
        }
    }
    list
}

pub(super) fn switch_local(
    mut project: Signal<Workspace>,
    mut catalog: Signal<Catalog>,
    id: u32,
    sync: WorkspaceSync,
    flush: Callback<()>,
) {
    let mut next = catalog.peek().clone();
    if !next.workspaces.iter().any(|entry| entry.id == id) {
        return;
    }
    next.update(project.peek().clone());
    next.active = id;
    sync.local();
    project.set(next.current().clone());
    catalog.set(next);
    flush.call(());
}

#[component]
pub(super) fn Choices(
    mut project: Signal<Workspace>,
    mut catalog: Signal<Catalog>,
    mut open: Signal<bool>,
    local: bool,
) -> Element {
    let sync = use_context::<WorkspaceSync>();
    let access = use_context::<server_access::AccessState>();
    let flush = use_context::<FlushCatalog>().0;
    let mut target = use_context::<Target>();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let endpoint = use_memo(move || crate::media::server_url(&project.read(), "").ok());
    let listing = use_resource(move || {
        let url = endpoint();
        let session = access.session.read().clone();
        let known = catalog.peek().known_servers();
        async move {
            let (Some(url), Some(session)) = (url, session) else {
                return Listing::default();
            };
            discover(
                url,
                session.server_id,
                session
                    .device
                    .permissions
                    .contains(&acheflow_media_api::access::Permission::AccessManage),
                known,
            )
            .await
        }
    });
    let selected = catalog.read().active;
    let following = (sync.following)();
    let locked = busy()
        || try_consume_context::<crate::live_client::LiveClient>()
            .is_some_and(|live| (live.busy)() || (live.scoped_pending)());
    let active = project.read().target();
    let records = if local {
        let c = catalog.read();
        let mut seen = std::collections::BTreeSet::new();
        c.workspaces
            .iter()
            .filter(|w| seen.insert((&w.config.id, &w.config.server_url)))
            .map(|w| {
                let w = if w.belongs_to(&c.active_record().config) {
                    c.active_record()
                } else {
                    w
                };
                (
                    w.id,
                    w.config.name.clone(),
                    w.replica.is_some(),
                    crate::media::server_url(&w.config, "").unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut available = listing.read().clone();
    if !crate::server_settings::service_allowed(
        acheflow_media_api::server::MODERATION,
        acheflow_media_api::access::Permission::ModerationMode,
    ) && let Some(list) = &mut available
    {
        list.moderation.clear();
    }
    rsx! {
        div {class:"project-picker",
            if local {
                h3 {{tr("Local drafts")}}
                div {class:"workspace-list",role:"group","aria-label":tr("Local drafts"),
                    for (id,name,cached,address) in records {
                        button { key:"{id}", disabled:locked,
                            class:if id==selected && !following && target().is_none() {"selected"}else{""},
                            onclick:move |_|{
                                target.set(None);
                                switch_local(project,catalog,id,sync,flush);
                                open.set(false);
                            },
                            "{name}"
                            small {if cached {{tr("Local copy")} " · "} "{address}"}
                        }
                    }
                }
            }
            if let (Some(url),Some(actor))=(endpoint(),(access.session)()){
                super::saved::SavedProjects{key:"{url}-{actor.server_id}-{actor.user.id}-{actor.device.id}-{actor.project_id}",url,actor}
            }
            h3 {{tr("Network workspaces")}}
            if let Some(list)=available {
                if list.projects.is_empty() && list.moderation.is_empty() {
                    p {class:"form-help",{tr("No accessible network workspaces found.")}}
                }
                for entry in list.projects {
                    {
                        let chosen=following && target().is_none() && active==entry.summary.target() && endpoint().as_ref()==Some(&entry.endpoint);
                        let choice=entry.clone();
                        rsx! {
                            button {key:"{entry.endpoint}/{entry.summary.id}/{entry.summary.project_id}",class:if chosen {"network-choice selected"} else {"network-choice"},
                                disabled:locked,
                                onclick:move |_| {
                                    if *busy.peek() {return;}
                                    let choice=choice.clone();
                                    let owner=(catalog.peek().active,project.peek().server_url.clone(),access.session.peek().clone());
                                    busy.set(true);
                                    error.set(String::new());
                                    spawn(async move {
                                        let result=choice.load().await;
                                        busy.set(false);
                                        if owner!=(catalog.peek().active,project.peek().server_url.clone(),access.session.peek().clone()) {return;}
                                        let mut next=catalog.peek().clone();
                                        let result=result.and_then(|state|next.sync_server_at(&project.peek(),&state,&choice.endpoint));
                                        match result {
                                            Ok(Some(update))=>{
                                                target.set(None);
                                                sync.begin_selection(true);
                                                project.set(update.project);
                                                catalog.set(next);
                                                flush.call(());
                                                open.set(false);
                                            }
                                            Ok(None)=>error.set(CHANGED.into()),
                                            Err(e)=>error.set(e)
                                        }
                                    });
                                },
                                "{entry.summary.name}" small {"{entry.endpoint}"}
                            }
                        }
                    }
                }
                if !list.moderation.is_empty() {
                    h3 {{tr("Moderation")}}
                    for item in list.moderation {
                        {
                            let choice=item.clone();
                            rsx! {
                                button {key:"{item.server_id}/{item.workspace_id}",disabled:locked,
                                    class:if target().as_ref()==Some(&item) {"network-choice selected"}else{"network-choice"},
                                    onclick:move |_|{target.set(Some(choice.clone()));open.set(false);},
                                    "{item.name}" small {"{item.workspace_id}"}
                                }
                            }
                        }
                    }
                }
                if let Some(message)=list.warning {p {class:"form-help",{tr_text(message)}}}
            } else {
                p {role:"status",class:"form-help",{tr("Checking network access…")}}
            }
            if !error.read().is_empty(){p {role:"alert",class:"field-error",{tr_text(error())}}}
        }
    }
}

#[component]
pub(crate) fn NetworkPicker(
    project: Signal<Workspace>,
    catalog: Signal<Catalog>,
    mut open: Signal<bool>,
) -> Element {
    rsx! {
        if open() {
            div {class:"workspace-controls",
                section {class:"workspace-manager",id:"workspace-manager",
                    div {class:"panel-heading",h2 {{tr("Workspaces")}}button {onclick:move |_|open.set(false),{tr("Close")}}}
                    Choices {project,catalog,open,local:false}
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "picker_tests.rs"]
mod tests;
