mod anchors;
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
pub(super) fn Servers(endpoint: String, sync: bool) -> Element {
    let mut connection = use_signal(|| None::<ServerConnection>);
    let mut stale = use_signal(|| false);
    let mut refresh = use_signal(|| 0u64);
    let connection_url = format!("{endpoint}/connection");
    let load_url = connection_url.clone();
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
                    Err(_) => {
                        stale.set(true);
                    }
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });

    let current = connection();
    let access = use_context::<AccessState>();
    let local_id = access
        .session
        .read()
        .as_ref()
        .map(|session| session.server_id.clone())
        .unwrap_or_default();
    let reload = Callback::new(move |()| *refresh.write() += 1);
    rsx! {
        section { class:"access-card access-devices-card access-servers-card",
            div {class:"access-card-heading", h3 {{tr(if sync {"Synchronization"} else {"Servers"})}}}
            if stale() {
                p {class:"access-error", role:"alert", {tr("Cannot refresh the server list.")}}
            }
            if let Some(current) = current.as_ref() {
                if !sync {
                    div {class:"network-summary",
                        strong {{tr("This server")}}
                        if current.roster.as_ref().is_some_and(|r| r.coordinator_id==local_id) {
                            span {{tr("Coordinator")}}
                        }
                        if let Some(roster)=current.roster.as_ref() {
                            for member in roster.members.iter() {
                                span {key:"{member.id}", "{member.name} · ",{ROLES.iter().find(|(role,_,_)| *role==member.role).map(|(_,_,label)|tr(label)).unwrap_or_default()}}
                            }
                        }
                    }
                }
                if current.directory_roles_writable && !stale() {
                    p {role:"status", {tr("Server membership changes are committed through OpenRaft")}}
                } else if let Some(recovery) = current.directory_recovery.as_ref().filter(|_| !stale()) {
                    p {role:"status", {trf("Network directory via {0} · read-only",
                        &[&server_label(&local_id, current.roster.as_ref(), &recovery.anchor_id)])}}
                    p {class:"access-footnote", "{recovery.endpoint}"}
                } else if let Some(url) = current.coordinator_url.as_ref() {
                    p {class:"access-footnote", "{url}"}
                    p {role:"status", {
                        match current.state {
                            State::Standalone => "",
                            State::Pending => tr("Server connection pending"),
                            State::Connected if current.roster.as_ref().is_some_and(|roster| roster.directory_writes_sealed) =>
                                tr("Network directory is read-only"),
                            State::Connected => tr("Connected to coordinator"),
                            State::Unreachable => tr("Coordinator unavailable. Showing the saved server list."),
                            State::Revoked => tr("Server access revoked by the coordinator"),
                        }
                    }}
                }
                if let Some(replica) = current.directory_replica.as_ref() {
                    if !stale() && replica.caught_up {
                        p {{trf("Network directory replica synchronized · revision {0}", &[&replica.roster_revision])}}
                    } else {
                        p {class:"form-help", {trf("Saved network directory replica · revision {0}", &[&replica.roster_revision])}}
                    }
                } else if current.roster.as_ref().is_some_and(|roster|
                    roster.coordinator_id != local_id && roster.anchors.contains_key(&local_id)
                ) {
                    p {class:"form-help",{tr("Waiting for the network directory replica.")}}
                }
                if let Some(handoff) = current.directory_handoff.as_ref() {
                    p {role:"status",{trf("Network directory handoff recorded for {0} · revision {1}",
                        &[&server_label(&local_id,current.roster.as_ref(),&handoff.successor_id), &handoff.directory_revision])}}
                }
                if matches!(current.state, State::Connected | State::Unreachable) {
                    if let Some(project) = current.local_project.as_ref() {
                        ProjectVersion {label:"Local saved project", project:project.clone()}
                    }
                    if let Some(project) = current.coordinator_project.as_ref() {
                        ProjectVersion {label:"Coordinator saved project", project:project.clone()}
                    }
                }
                if sync && !stale() && (!current.message_support.is_empty() || current.directory_roles_writable || current.workspace_rules_writable == Some(true)) {
                    if current.state != State::Connected || current.directory_roles_writable || current.workspace_rules_writable == Some(true) {
                        workspace_voters::WorkspaceGroups {
                            local_id:local_id.clone(), connection:current.clone(),
                            edit_endpoint:((current.state == State::Standalone && current.directory_handoff.is_none()
                                && !current.roster.as_ref().is_some_and(|roster| roster.directory_writes_sealed))
                                || current.directory_roles_writable)
                                .then(||endpoint.clone()),
                            workspace_leader_endpoint:(current.workspace_rules_writable == Some(true)).then(||endpoint.clone()),
                            onchanged:reload,
                        }
                    }
                    SupportedMessages {
                        local_id:local_id.clone(),
                        roster:current.roster.clone(),
                        nodes:current.message_support.clone(),
                    }
                }
            }
            if let Some(current) = current.as_ref() {
                if sync && crate::server_access::allows_all(&acheflow_media_api::access::Permission::WORKSPACE_MANAGEMENT) {
                    if let Some(local_project) = &current.local_project {
                        div {key:"{endpoint}",
                            if let Some(summary) = &local_project.summary {
                                executor_rules::ExecutorRulesPanel {
                                    key:"{summary.id}",
                                    endpoint:format!("{endpoint}/executor-rules"),
                                    editable:!stale() && current.workspace_rules_writable.unwrap_or(
                                        current.state == State::Standalone && current.directory_handoff.is_none()
                                    ),
                                    onchanged:reload,
                                }
                            }
                            project_copies::ProjectCopies {
                                endpoint:endpoint.clone(),
                                connected:current.state == State::Connected,
                                local_project:local_project.clone(),
                                onchanged:reload,
                            }
                        }
                    }
                }
                if !sync {if current.state == State::Standalone {
                    MembershipControls {
                        role_endpoint:None,
                        endpoint:(current.directory_handoff.is_none()
                            && !current.roster.as_ref().is_some_and(|roster| roster.directory_writes_sealed))
                            .then(||endpoint.clone()),
                        roster:current.roster.clone(),
                        onchanged:reload,
                    }
                } else if current.state == State::Connected
                    && !current.roster.as_ref().is_some_and(|roster| roster.directory_writes_sealed) {
                    if let (Some(url), Some(roster)) = (&current.coordinator_url, &current.roster) {
                        coordinator::CoordinatorControls {
                            key:"{url}/{roster.coordinator_id}",
                            url:url.clone(),
                            roster:roster.clone(),
                            local_id:local_id.clone(),
                            workspace_connection:(!stale()).then(||current.clone()),
                            onchanged:reload,
                        }
                    }
                } else if current.roster.is_some() {
                    MembershipControls {
                        endpoint:None,
                        role_endpoint:(!stale() && current.directory_roles_writable).then(||endpoint.clone()),
                        roster:current.roster.clone(),
                        onchanged:reload,
                    }
                }
            }}
            if let Some(current) = current.filter(|current| !sync && current.can_connect) {
                JoinCoordinator {
                    key: "{connection_url}",
                    url: connection_url,
                    saved_coordinator: current.coordinator_url,
                    state: current.state,
                    onchanged: reload,
                }
            }
        }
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
                if anchor_endpoint.is_some() || current.anchors.contains_key(&current.coordinator_id) {
                    div {class:"access-device-row",
                        div {class:"access-device-copy",
                            strong {{tr("Coordinator")}}
                            anchors::AnchorSettings {
                                key:"{current.coordinator_id}:{current.anchors.get(&current.coordinator_id):?}",
                                endpoint:anchor_endpoint.as_ref().map(|base|format!("{base}/anchors/{}", current.coordinator_id)),
                                saved:current.anchors.get(&current.coordinator_id).cloned(),
                                onchanged,
                            }
                        }
                    }
                }
                if current.members.is_empty() {
                    p {class:"access-servers-note", {tr("No other servers have joined.")}}
                }
                for member in current.members.iter().cloned() {
                    div {key:"{member.id}", class:"access-device-row",
                        div {class:"access-device-copy", strong {"{member.name}"}
                            if edit_members {
                                MemberRole {
                                    id:member.id.clone(),
                                    name:member.name.clone(),
                                    role:member.role,
                                    busy:busy(),
                                    onupdate:update_member,
                                }
                            } else {
                                p {{ROLES.iter().find(|(role, _, _)| *role == member.role).map(|(_, _, label)| tr(label)).unwrap_or_default()}}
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
                                    if let Some(code) = code {
                                        if !client.copy_text(code).await {
                                            show_code.set(true);
                                        }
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
        div {class:"access-connect-form",
            h4 {{tr("Join a coordinator")}}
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
            if !error.read().is_empty() {
                p {class:"access-error", role:"alert", {tr_text(error())}}
            }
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
