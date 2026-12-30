mod anchors;
mod catalog;
mod coordinator;
mod directory_handoff;
mod executor_rules;
mod project_copies;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod workspace_voters;

use super::{AccessState, decode, get, request};
use crate::{
    extension_panel::KeyedPanelSelect,
    localization::{tr, tr_text, trf},
    server_settings::ActionButton,
};
use acheflow_media_api::{
    access::Invitation,
    peer_messages::ServerMessageSupport,
    server_membership::{
        ConnectServerRequest, ServerConnection, ServerConnectionState as State,
        ServerInviteRequest, ServerRole, ServerRoster,
    },
};
use dioxus_native::prelude::*;
use std::time::Duration;

const ROLES: [(ServerRole, &str, &str); 3] = [
    (ServerRole::Live, "live", "Live"),
    (ServerRole::Relay, "relay", "Relay"),
    (ServerRole::Moderation, "moderation", "Moderation"),
];

fn role_options() -> Vec<(String, String)> {
    ROLES
        .iter()
        .map(|(_, key, label)| ((*key).into(), tr(label).into()))
        .collect()
}

fn role_for_key(key: &str) -> Option<ServerRole> {
    ROLES
        .iter()
        .find(|(_, value, _)| *value == key)
        .map(|(role, _, _)| *role)
}

#[component]
pub(crate) fn NetworkMembership(
    endpoint: String,
    section: &'static str,
    ondevices: Callback<()>,
) -> Element {
    let mut connection = use_signal(|| None::<ServerConnection>);
    let mut stale = use_signal(|| false);
    let mut refresh = use_signal(|| 0u64);
    let load_url = format!("{endpoint}/connection");
    use_resource(move || {
        refresh();
        let url = load_url.clone();
        async move {
            loop {
                match get::<ServerConnection>(&url).await {
                    Ok(current) => {
                        if connection.peek().as_ref() != Some(&current) {
                            connection.set(Some(current));
                        }
                        stale.set(false);
                    }
                    Err(_) => stale.set(true),
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });

    let local_id = use_context::<AccessState>()
        .session
        .read()
        .as_ref()
        .map(|session| session.server_id.clone())
        .unwrap_or_default();
    let reload = Callback::new(move |()| *refresh.write() += 1);
    let Some(current) = connection() else {
        return rsx! {
            if section!="Participants" {
                if stale() {
                    p {class:"access-error", role:"alert", {tr("Cannot refresh the server list.")}}
                } else {
                    p {class:"form-help", role:"status", {tr("Loading network directory…")}}
                }
            }
        };
    };
    let coordinator = match (&current.coordinator_url, &current.roster) {
        (Some(url), Some(roster))
            if current.state == State::Connected && !roster.directory_writes_sealed =>
        {
            Some((url.clone(), roster.coordinator_id.clone()))
        }
        _ => None,
    };
    rsx! {
        if let Some((url, id)) = coordinator {
            coordinator::CoordinatorAccess {
                key:"{url}/{id}",
                url, expected_id:id,
                endpoint, local_id, section, current, stale:stale(), onchanged:reload, ondevices,
            }
        } else {
            NetworkContent {
                endpoint, local_id, section, current, stale:stale(), onchanged:reload, ondevices,
            }
        }
    }
}

#[component]
fn NetworkContent(
    endpoint: String,
    local_id: String,
    section: &'static str,
    current: ServerConnection,
    stale: bool,
    #[props(default)] coordinator: Option<String>,
    #[props(default)] coordinator_manager: Option<String>,
    onchanged: Callback<()>,
    ondevices: Callback<()>,
) -> Element {
    if matches!(section, "Participants" | "Devices") {
        return rsx! {};
    }

    let roster = current.roster.as_ref();
    let local_directory = !stale
        && current.state == State::Standalone
        && current.directory_handoff.is_none()
        && !roster.is_some_and(|roster| roster.directory_writes_sealed);
    let writable_directory = !stale && current.directory_roles_writable;
    let coordinator_manager = coordinator_manager.filter(|_| !stale);
    let member_endpoint = local_directory
        .then(|| endpoint.clone())
        .or(coordinator_manager.clone());
    let show_groups = !stale
        && (!current.message_support.is_empty()
            || !current.workspace_voters.is_empty()
            || current.directory_roles_writable
            || current.workspace_rules_writable == Some(true));
    let can_manage_workspace = crate::server_access::allows_all(
        &acheflow_media_api::access::Permission::WORKSPACE_MANAGEMENT,
    );

    rsx! {
        section {class:"access-card access-servers-card network-card",
            div {class:"access-card-heading", h3 {
                {tr(match section {
                    "Overview" => "Network topology",
                    "Servers" => "Server directory",
                    _ => "Workspace synchronization",
                })}
            }}
            if stale {
                p {class:"access-error", role:"alert", {tr("Cannot refresh the server list.")}}
            }
            if section=="Overview" || section=="Servers" {
                DirectoryStatus {local_id:local_id.clone(), current:current.clone(), stale}
            }
            if section=="Overview" {
                Topology {local_id:local_id.clone(), current:current.clone(), stale}
            } else if section=="Servers" {
                if !stale && current.can_disconnect {
                    if let Some(link)=current.roster.as_ref() {
                        DisconnectCoordinator {
                            key:"{endpoint}/{link.coordinator_id}/{link.revision}",
                            url:format!("{endpoint}/connection?coordinator={}&revision={}",link.coordinator_id,link.revision),
                            address:current.coordinator_url.clone().unwrap_or_default(),
                            onchanged,
                        }
                    }
                }
                if !stale && coordinator.is_some() && coordinator_manager.is_none() && !writable_directory {
                    div {class:"network-card-action",
                        p {class:"form-help", {tr("Sign in to the coordinator in Devices to manage this server directory.")}}
                        ActionButton {onclick:move |_|ondevices.call(()),{tr("Open Devices")}}
                    }
                }
                MembershipControls {
                    local_id:local_id.clone(),
                    endpoint:member_endpoint,
                    role_endpoint:writable_directory.then(|| endpoint.clone()),
                    roster:current.roster.clone(),
                    onchanged,
                }
            } else if section=="Synchronization" {
                p {class:"form-help",{tr("Opening a shared project leaves running jobs unchanged. Use project copies only for explicit imports.")}}
                if let Some(project) = current.local_project.as_ref() {
                    ProjectVersion {label:"Local saved project", project:project.clone()}
                }
                if let Some(project) = current.coordinator_project.as_ref() {
                    ProjectVersion {label:"Coordinator saved project", project:project.clone()}
                }
                if show_groups {
                    workspace_voters::WorkspaceGroups {
                        local_id:local_id.clone(), connection:current.clone(),
                        edit_endpoint:member_endpoint.or_else(||writable_directory.then(||endpoint.clone())),
                        workspace_leader_endpoint:(current.workspace_rules_writable == Some(true)).then(||endpoint.clone()),
                        onchanged,
                    }
                }
                if can_manage_workspace && let Some(local_project) = &current.local_project {
                    div {key:"{endpoint}-{local_project.summary.as_ref().map(|s|s.id.as_str()).unwrap_or_default()}",
                        if let Some(summary) = &local_project.summary {
                            if current.workspace_rules_writable.is_some() {
                                catalog::Projects {
                                    key:"catalog-{summary.id}",
                                    endpoint:format!("{endpoint}/project-catalog"),
                                    workspace:summary.id.clone(),
                                    installed:summary.project_id.clone(),
                                    revision:local_project.revision,
                                }
                            }
                            executor_rules::ExecutorRulesPanel {
                                endpoint:format!("{endpoint}/executor-rules"),
                                editable:!stale && current.workspace_rules_writable.unwrap_or(
                                    current.state == State::Standalone && current.directory_handoff.is_none()
                                ),
                                onchanged,
                            }
                        }
                        project_copies::ProjectCopies {
                            endpoint:endpoint.clone(),
                            connected:!stale && current.state == State::Connected,
                            local_project:local_project.clone(),
                            onchanged,
                        }
                    }
                }
            }
            if !stale && (section=="Overview" || section=="Synchronization") && !current.message_support.is_empty() {
                SupportedMessages {local_id, roster:current.roster, nodes:current.message_support}
            }
        }
        if section=="Servers" && !stale && current.can_connect {
            section {class:"access-card access-servers-card network-card",
                JoinCoordinator {
                    key:"{endpoint}",
                    url:format!("{endpoint}/connection"),
                    saved_coordinator:current.coordinator_url,
                    state:current.state,
                    onchanged,
                }
            }
        }
    }
}

#[component]
fn DirectoryStatus(local_id: String, current: ServerConnection, stale: bool) -> Element {
    let roster = current.roster.as_ref();
    rsx! {
        p {role:"status", {
            tr(match current.state {
                _ if stale => "Showing the last known network directory.",
                State::Standalone if roster.is_some_and(|roster| !roster.members.is_empty()) =>
                    "This server coordinates the network",
                State::Standalone => "Standalone server",
                State::Pending => "Server connection pending",
                State::Connected => "Connected to coordinator",
                State::Unreachable => "Coordinator unavailable. Showing the saved server list.",
                State::Incompatible => "Incompatible server membership protocol. Upgrade both servers.",
                State::Revoked => "Server access revoked by the coordinator",
            })
        }}
        if let Some(url) = current.coordinator_url.as_ref() {
            p {class:"access-footnote", "{url}"}
        }
        if current.directory_roles_writable && !stale {
            p {role:"status", {tr("Server membership changes are committed through OpenRaft")}}
        } else if let Some(recovery) = current.directory_recovery.as_ref().filter(|_| !stale) {
            p {role:"status", {trf("Network directory via {0} · read-only",
                &[&server_label(&local_id, roster, &recovery.anchor_id)])}}
            p {class:"access-footnote", "{recovery.endpoint}"}
        } else if roster.is_some_and(|roster| roster.directory_writes_sealed) {
            p {role:"status", {tr("Network directory is read-only")}}
        }
        if let Some(replica) = current.directory_replica.as_ref() {
            p {class:"form-help", {trf(
                if !stale && replica.caught_up {"Network directory replica synchronized · revision {0}"}
                else {"Saved network directory replica · revision {0}"},
                &[&replica.roster_revision]
            )}}
        } else if roster.is_some_and(|roster| roster.coordinator_id != local_id && roster.anchors.contains_key(&local_id)) {
            p {class:"form-help",{tr("Waiting for the network directory replica.")}}
        }
        if let Some(handoff) = current.directory_handoff.as_ref() {
            p {role:"status",{trf("Network directory handoff recorded for {0} · revision {1}",
                &[&server_label(&local_id,roster,&handoff.successor_id), &handoff.directory_revision])}}
        }
    }
}

#[component]
fn Topology(local_id: String, current: ServerConnection, stale: bool) -> Element {
    let Some(roster) = current.roster.as_ref() else {
        return rsx! {p {class:"form-help",{tr("No network directory available.")}}};
    };
    let discovery = !stale && matches!(current.state, State::Connected | State::Standalone);
    rsx! {
        div {class:"network-topology",
            article {class:"network-node network-coordinator",
                h4 {{tr("Coordinator")}}
                if roster.coordinator_id == local_id {span {class:"badge",{tr("This server")}}}
                if roster.anchors.contains_key(&roster.coordinator_id) {span {class:"badge",{tr("Anchor server")}}}
            }
            if !roster.members.is_empty() {
                ul {class:"network-topology-peers",
                    for member in &roster.members {
                        li {key:"{member.id}",class:"network-node",
                            h4 {"{member.name}"}
                            if member.id == local_id {span {class:"badge",{tr("This server")}}}
                            span {class:"badge",{tr(server_role_label(member.role))}}
                            if roster.anchors.contains_key(&member.id) {span {class:"badge",{tr("Anchor server")}}}
                            if member.id != local_id {
                                p {{tr(if discovery && current.message_support.iter().any(|node|node.server_id==member.id && node.valid_for_ms>0)
                                    {"Recently seen"} else {"Reachability unknown"})}}
                            }
                        }
                    }
                }
            }
        }
    }
}

fn server_role_label(role: ServerRole) -> &'static str {
    match role {
        ServerRole::Live => "Live",
        ServerRole::Relay => "Relay",
        ServerRole::Moderation => "Moderation",
    }
}

fn server_label<'a>(local_id: &str, roster: Option<&'a ServerRoster>, id: &'a str) -> &'a str {
    if local_id == id {
        tr("This server")
    } else if roster.is_some_and(|roster| roster.coordinator_id == id) {
        tr("Coordinator")
    } else {
        roster
            .and_then(|roster| roster.members.iter().find(|member| member.id == id))
            .map_or(id, |member| member.name.as_str())
    }
}

#[component]
fn ServerDisclosure(label: &'static str, children: Element) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div {class:"access-server-disclosure",
            ActionButton {
                class:"access-server-disclosure-toggle",
                expanded:open(),
                onclick:move |_|open.toggle(),
                span {"{label}"}
                span {"aria-hidden":"true", if open() {"−"} else {"+"}}
            }
            div {hidden:!open(), {children}}
        }
    }
}

#[component]
fn SupportedMessages(
    local_id: String,
    roster: Option<ServerRoster>,
    nodes: Vec<ServerMessageSupport>,
) -> Element {
    rsx! {
        ServerDisclosure {label:tr("Supported server messages"),
            for node in nodes {
                {
                    let name = server_label(&local_id, roster.as_ref(), &node.server_id);
                    let versions = node.support.versions.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
                    let topics = node.support.topics.join(", ");
                    rsx! {
                        div {key:"{node.server_id}", class:"access-device-row",
                            div {class:"access-device-copy",
                                strong {"{name}"}
                                match &node.workspace {
                                    Some(acheflow_media_api::peer_messages::ActiveWorkspace::Active {id}) => rsx! {
                                        p {{trf("Active workspace · {0}", &[id])}}
                                    },
                                    Some(acheflow_media_api::peer_messages::ActiveWorkspace::Inactive) => rsx! {
                                        p {{tr("No active workspace")}}
                                    },
                                    None => rsx! {p {{tr("Active workspace unknown")}}},
                                }
                                p {{trf("Protocol versions · {0}", &[&versions])}}
                                if node.support.topics.is_empty() {
                                    p {{tr("No advertised message types")}}
                                } else {
                                    p {"{topics}"}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ProjectVersion(
    label: &'static str,
    project: acheflow_media_api::server_workspace::SavedProject,
) -> Element {
    rsx! {
        div {class:"access-device-row",
            div {class:"access-device-copy",
                strong {{tr(label)}}
                if let Some(summary) = project.summary {
                    p {{trf("{0} · revision {1}", &[&summary.name, &project.revision])}}
                } else {
                    p {{tr("No workspace saved yet")}}
                }
            }
        }
    }
}

#[component]
fn MembershipControls(
    #[props(default)] local_id: String,
    endpoint: Option<String>,
    role_endpoint: Option<String>,
    roster: Option<ServerRoster>,
    onchanged: Callback<()>,
) -> Element {
    let member_endpoint = endpoint.clone().or(role_endpoint);
    let edit_members = member_endpoint.is_some();
    let mut role = use_signal(|| ServerRole::Live);
    let mut action_error = use_signal(String::new);
    let mut invitation = use_signal(|| None::<String>);
    let mut show_code = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let clipboard = try_consume_context::<crate::live_client::LiveClient>();
    let invite_target = member_endpoint.clone();
    let can_plan_handoff = endpoint.is_some();
    let anchor_endpoint = member_endpoint.clone();
    let create = move |_| {
        if *busy.peek() {
            return;
        }
        let Some(endpoint) = &invite_target else {
            return;
        };
        let url = format!("{endpoint}/invitations");
        busy.set(true);
        action_error.set(String::new());
        let selected = role();
        spawn(async move {
            let result = async {
                let response = request(reqwest::Method::POST, &url)?
                    .timeout(Duration::from_secs(5))
                    .json(&ServerInviteRequest { role: selected })
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                decode::<Invitation>(response).await
            }
            .await;
            match result {
                Ok(ready) => {
                    show_code.set(false);
                    invitation.set(Some(ready.code));
                }
                Err(error) => action_error.set(error),
            }
            busy.set(false);
        });
    };
    let update_member = Callback::new(move |(id, role): (String, Option<ServerRole>)| {
        if *busy.peek() {
            return;
        }
        let Some(endpoint) = &member_endpoint else {
            return;
        };
        busy.set(true);
        action_error.set(String::new());
        let url = format!("{endpoint}/members/{id}");
        spawn(async move {
            let result = async {
                let request = match role {
                    Some(role) => request(reqwest::Method::PUT, &url)?.json(&role),
                    None => request(reqwest::Method::DELETE, &url)?,
                };
                let response = request
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                if response.status().is_success() {
                    Ok(())
                } else {
                    decode::<()>(response).await
                }
            }
            .await;
            match result {
                Ok(()) => onchanged.call(()),
                Err(error) => action_error.set(error),
            }
            busy.set(false);
        });
    });
    let selected = ROLES.iter().find(|(value, _, _)| *value == role()).unwrap();
    rsx! {
        if !action_error.read().is_empty() {
            p {class:"access-error", role:"alert", {tr_text(action_error())}}
        }
            if let Some(current) = roster {
                if can_plan_handoff && let Some(endpoint) = &anchor_endpoint
                    && current.members.iter().any(|member|current.anchors.contains_key(&member.id))
                {
                    directory_handoff::DirectoryTransfer {
                        key:"{endpoint}:{current.revision}",
                        endpoint:format!("{endpoint}/directory-handoff"), roster:current.clone(), onchanged,
                    }
                }
                div {class:"network-server-grid",
                    article {class:"network-node network-server-card",
                        h4 {{tr("Coordinator")}}
                        if current.coordinator_id == local_id {span {class:"badge",{tr("This server")}}}
                        div {class:"access-device-copy",
                            anchors::AnchorSettings {
                                key:"{current.coordinator_id}:{current.anchors.get(&current.coordinator_id):?}",
                                endpoint:anchor_endpoint.as_ref().map(|base|format!("{base}/anchors/{}", current.coordinator_id)),
                                saved:current.anchors.get(&current.coordinator_id).cloned(),
                                onchanged,
                            }
                        }
                    }
                for member in current.members.iter().cloned() {
                    article {key:"{member.id}", class:"network-node network-server-card",
                        h4 {"{member.name}"}
                        if member.id == local_id {span {class:"badge",{tr("This server")}}}
                        span {class:"badge",{tr(server_role_label(member.role))}}
                        div {class:"access-device-copy",
                            if edit_members {
                                MemberRole {
                                    id:member.id.clone(),
                                    name:member.name.clone(),
                                    role:member.role,
                                    busy:busy(),
                                    onupdate:update_member,
                                }
                            }
                            anchors::AnchorSettings {
                                key:"{member.id}:{current.anchors.get(&member.id):?}",
                                endpoint:anchor_endpoint.as_ref().map(|base|format!("{base}/anchors/{}",member.id)),
                                saved:current.anchors.get(&member.id).cloned(),
                                onchanged,
                            }
                        }
                        if edit_members {
                            ActionButton {class:"access-revoke", disabled:busy(),
                                onclick:move |_|update_member.call((member.id.clone(), None)), {tr("Remove")}
                            }
                        }
                    }
                }
                }
                if current.members.is_empty() {
                    p {class:"access-servers-note", {tr("No other servers have joined.")}}
                }
            }
            if edit_members {
                if let Some(code) = invitation() {
                    div {class:"access-invitation-ready",
                        div {class:"access-invitation-code",
                            input {r#type:if show_code() {"text"} else {"password"}, readonly:true,
                                value:code.clone(), "aria-label":tr("One-time server invitation code")}
                            ActionButton {class:"access-text-button", onclick:move |_|show_code.toggle(),
                                if show_code() {{tr("Hide")}} else {{tr("Show")}}
                            }
                        }
                        if let Some(client) = clipboard {
                            ActionButton {class:"access-text-button", onclick:move |_| {
                                let code = invitation.peek().clone();
                                spawn(async move {
                                    if let Some(code) = code && !client.copy_text(code).await {
                                        show_code.set(true);
                                    }
                                });
                            }, {tr("Copy invitation")}}
                        }
                        p {class:"access-footnote", {tr("One use. Expires 10 minutes after creation.")}}
                        ActionButton {class:"access-text-button", onclick:move |_|invitation.set(None),
                            {tr("Create another invitation")}
                        }
                    }
                } else {
                    div {class:"access-server-invite",
                        KeyedPanelSelect {
                            label:tr("Server role"),
                            value:selected.1.to_owned(),
                            options:role_options(),
                            onselect:move |key:String| {
                                if let Some(selected) = role_for_key(&key) {
                                    role.set(selected);
                                }
                            },
                        }
                        ActionButton {class:"primary", disabled:busy(), onclick:create,
                            {tr("Invite server")}
                        }
                    }
                }
            }
    }
}

#[component]
fn MemberRole(
    id: String,
    name: String,
    role: ServerRole,
    busy: bool,
    onupdate: Callback<(String, Option<ServerRole>)>,
) -> Element {
    let (_, key, label) = ROLES.iter().find(|(value, _, _)| *value == role).unwrap();
    rsx! {
        if busy {
            p {{tr(label)}}
        } else {
            KeyedPanelSelect {
                label: crate::localization::trf("Role · {0}", &[&name]),
                value: (*key).to_owned(),
                options: role_options(),
                onselect: move |key: String| {
                    if let Some(selected) = role_for_key(&key) {
                        onupdate.call((id.clone(), Some(selected)));
                    }
                },
            }
        }
    }
}

#[component]
fn DisconnectCoordinator(url: String, address: String, onchanged: Callback<()>) -> Element {
    let mut confirm = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    rsx! {
        div {class:"network-card-action",
            if confirm() {
                p {role:"alert",{trf("Disconnect from {0}? Local projects stay here. Remove the remaining entry on the coordinator separately.", &[&address])}}
                ActionButton {class:"access-revoke",disabled:busy(),onclick:move |_|{
                    if *busy.peek() {return;}
                    busy.set(true);
                    let url=url.clone();
                    spawn(async move {
                        let result=async {
                            let response=request(reqwest::Method::DELETE,&url)?.timeout(Duration::from_secs(10)).send().await.map_err(|_|"Cannot reach the server.")?;
                            decode::<ServerConnection>(response).await
                        }.await;
                        busy.set(false);
                        match result {
                            Ok(_)=>{confirm.set(false);onchanged.call(());},
                            Err(message)=>error.set(message),
                        }
                    });
                },{tr("Confirm disconnect")}}
                ActionButton {disabled:busy(),onclick:move |_|confirm.set(false),{tr("Cancel")}}
                if !error.read().is_empty(){p {role:"alert",class:"access-error",{tr_text(error())}}}
            } else {
                ActionButton {onclick:move |_|{error.set(String::new());confirm.set(true);},{tr("Disconnect from coordinator")}}
            }
        }
    }
}

#[component]
fn JoinCoordinator(
    url: String,
    saved_coordinator: Option<String>,
    state: State,
    onchanged: Callback<()>,
) -> Element {
    let mut coordinator = use_signal(|| saved_coordinator.clone().unwrap_or_default());
    let mut name = use_signal(String::new);
    let mut code = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let submit_url = url.clone();
    let submit = move |_| {
        if *busy.peek() {
            return;
        }
        let connection = ConnectServerRequest {
            coordinator_url: coordinator().trim().to_owned(),
            name: name().trim().to_owned(),
            code: code().trim().to_owned(),
        };
        code.set(String::new());
        let url = submit_url.clone();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let response = request(reqwest::Method::POST, &url)?
                    .timeout(Duration::from_secs(8))
                    .json(&connection)
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                decode::<ServerConnection>(response).await
            }
            .await;
            match result {
                Ok(_) => onchanged.call(()),
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    };
    let clear = move |_| {
        if *busy.peek() {
            return;
        }
        let url = url.clone();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let response = request(reqwest::Method::DELETE, &url)?
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                decode::<ServerConnection>(response).await
            }
            .await;
            match result {
                Ok(_) => onchanged.call(()),
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    };

    rsx! {
        div {class:"access-connect-form coordinator-join",
            div {class:"access-card-heading",
                h3 {{tr("Join a coordinator")}}
                p {class:"access-footnote", {tr("On the coordinator, open Network → Servers, choose a role and select Invite server. Enter the coordinator address, a name for this server and the one-time server invitation code below.")}}
            }
            div {class:"coordinator-fields",
                label {class:"field", span {{tr("Coordinator address")}}
                    input {r#type:"url", maxlength:512, value:coordinator(), readonly:state == State::Pending,
                        disabled:busy(), oninput:move |event|coordinator.set(event.value())}
                }
                label {class:"field", span {{tr("Server name")}}
                    input {r#type:"text", maxlength:80, value:name(), disabled:busy(),
                        oninput:move |event|name.set(event.value())}
                }
                label {class:"field", span {{tr("One-time server invitation code")}}
                    input {r#type:"password", maxlength:36, autocomplete:"off", value:code(), disabled:busy(),
                        oninput:move |event|code.set(event.value())}
                }
            }
            if !error.read().is_empty() {
                p {class:"access-error", role:"alert", {tr_text(error())}}
            }
            div {class:"coordinator-actions",
                ActionButton {
                    class:"primary",
                    disabled:busy() || coordinator.read().trim().is_empty() || name.read().trim().is_empty() || code.read().trim().is_empty(),
                    onclick:submit, {tr("Join coordinator")}
                }
                if matches!(state, State::Pending | State::Revoked) {
                    ActionButton {class:"access-text-button", disabled:busy(), onclick:clear,
                        {tr("Clear saved connection")}
                    }
                }
            }
        }
    }
}
