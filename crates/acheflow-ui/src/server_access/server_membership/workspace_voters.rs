use super::{KeyedPanelSelect, ServerDisclosure, decode, get, request, server_label};
use crate::localization::{tr, tr_text, trf};
use acheflow_media_api::server_membership::{
    ServerConnection, SetWorkspaceVoters, TransferWorkspaceLeadership, WorkspaceVoterReplacement,
    WorkspaceVoters,
};
use dioxus_native::prelude::*;
use std::collections::BTreeSet;

#[component]
pub(super) fn WorkspaceGroups(
    local_id: String,
    connection: ServerConnection,
    edit_endpoint: Option<String>,
    workspace_leader_endpoint: Option<String>,
    onchanged: Callback<()>,
) -> Element {
    let groups = connection.active_workspace_groups();
    let workspaces = groups
        .keys()
        .copied()
        .chain(connection.workspace_voters.keys().map(String::as_str))
        .collect::<BTreeSet<_>>();
    if workspaces.is_empty() {
        return VNode::empty();
    }
    let label = |id| server_label(&local_id, connection.roster.as_ref(), id);
    rsx! {
        ServerDisclosure {label:tr("Active workspace groups"),
            for workspace in workspaces {
                {
                    let active = groups.get(workspace).map_or(&[][..], Vec::as_slice);
                    let configured = connection.workspace_voters.get(workspace);
                    let revision = configured.map_or(0, |voters| voters.revision);
                    let voters = configured.map_or(&[][..], |voters| voters.server_ids.as_slice());
                    let candidates = active.iter().copied().chain(voters.iter().map(String::as_str))
                        .collect::<BTreeSet<_>>()
                        .into_iter().map(|id| (id.to_owned(), label(id).to_owned())).collect::<Vec<_>>();
                    let leadership = connection.workspace_candidates(workspace);
                    let available = leadership.as_ref().map_or(0, |status| status.ordered.len());
                    let local = connection.local_project.as_ref()
                        .and_then(|project| project.summary.as_ref())
                        .is_some_and(|local| local.id == workspace);
                    let setup_endpoint = if local && connection.workspace_rules_writable.is_some() {
                        workspace_leader_endpoint.as_ref()
                    } else if configured.is_none() {
                        edit_endpoint.as_ref()
                    } else {
                        None
                    };
                    let transfer_targets = candidates.iter()
                        .filter(|(id, _)| id != &local_id && voters.contains(id))
                        .cloned()
                        .collect::<Vec<_>>();
                    let standby_options = candidates.iter()
                        .filter(|(id, _)| !voters.contains(id))
                        .cloned()
                        .collect::<Vec<_>>();
                    rsx! {
                        div {key:"{workspace}",class:"access-device-row",
                            div {class:"access-device-copy",
                                strong {"{workspace}"}
                                if !active.is_empty() {
                                    p {{active.iter().map(|id|label(id)).collect::<Vec<_>>().join(", ")}}
                                }
                                if let Some(configured) = configured {
                                    p {{trf("Configured voters · {0} active of {1} · majority {2}",
                                        &[&available, &voters.len(), &configured.majority()])}}
                                    p {{voters.iter().map(|id|label(id)).collect::<Vec<_>>().join(", ")}}
                                }
                                if let Some(leadership) = &leadership {
                                    if leadership.ordered.len() >= leadership.majority {
                                        p {{trf("Preferred coordinator candidate · {0}", &[&label(leadership.ordered[0])])}}
                                    } else {
                                        p {class:"form-help",{tr("Too few active voters for a workspace majority.")}}
                                    }
                                }
                                if local
                                    && let Some(endpoint) = workspace_leader_endpoint.as_ref()
                                    && !transfer_targets.is_empty()
                                {
                                    WorkspaceLeadershipTransfer {
                                        key:"{workspace}:{revision}",
                                        endpoint:format!("{endpoint}/workspaces/{workspace}/leadership-transfer"),
                                        revision,
                                        options:transfer_targets,
                                        onchanged,
                                    }
                                }
                                if local && let Some(endpoint) = workspace_leader_endpoint.as_ref() {
                                    VoterReplacementSetup {
                                        key:"{workspace}:{revision}",
                                        endpoint:format!("{endpoint}/workspaces/{workspace}/voter-replacement"),
                                        candidates:standby_options,
                                    }
                                }
                                if let Some(endpoint) = setup_endpoint
                                    && !candidates.is_empty()
                                {
                                    VoterSetup {
                                        key:"{workspace}:{revision}", endpoint:format!("{endpoint}/workspaces/{workspace}/voters"),
                                        revision, candidates, voters:voters.to_vec(), onchanged,
                                    }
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
fn VoterSetup(
    endpoint: String,
    revision: u64,
    candidates: Vec<(String, String)>,
    voters: Vec<String>,
    onchanged: Callback<()>,
) -> Element {
    let mut selected = use_signal(|| voters.iter().cloned().collect::<BTreeSet<_>>());
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    rsx! {
        details {
            summary {{tr("Configure workspace voters")}}
            form {
                onsubmit: move |event| {
                    event.prevent_default();
                    if busy() || selected.read().is_empty() { return; }
                    let endpoint = endpoint.clone();
                    let change = SetWorkspaceVoters {expected_revision: revision, server_ids: selected.read().iter().cloned().collect()};
                    busy.set(true);
                    error.set(String::new());
                    spawn(async move {
                        let result = async {
                            let response = request(reqwest::Method::PUT, &endpoint)?
                                .timeout(std::time::Duration::from_secs(5))
                                .json(&change)
                                .send().await.map_err(|_| "Cannot reach the server.".to_owned())?;
                            decode::<WorkspaceVoters>(response).await
                        }.await;
                        busy.set(false);
                        match result {
                            Ok(_) => onchanged.call(()),
                            Err(message) => error.set(message),
                        }
                    });
                },
                for (id, name) in candidates {
                    label {class:"toggle-field",key:"{id}",
                        input {r#type:"checkbox", checked:selected.read().contains(&id), disabled:busy(),
                            onchange:move |event| {
                                if event.checked() {
                                    selected.write().insert(id.clone());
                                } else {
                                    selected.write().remove(&id);
                                }
                            }
                        }
                        span {"{name}"}
                    }
                }
                button {r#type:"submit",disabled:busy() || selected.read().is_empty(),{tr("Save workspace voters")}}
                if !error.read().is_empty() {
                    p {class:"access-error",role:"alert",{tr_text(error.read().as_str())}}
                }
            }
        }
    }
}

#[component]
fn WorkspaceLeadershipTransfer(
    endpoint: String,
    revision: u64,
    options: Vec<(String, String)>,
    onchanged: Callback<()>,
) -> Element {
    let mut selected = use_signal(|| {
        options
            .first()
            .map(|(id, _)| id.clone())
            .unwrap_or_default()
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let eligible = options.iter().any(|(id, _)| id == &selected());
    rsx! {
        details {
            summary {{tr("Transfer workspace leadership")}}
            KeyedPanelSelect {
                label:tr("New workspace leader"),
                value:selected(),
                options,
                onselect:move |id:String| {
                    if !busy() {
                        selected.set(id);
                        error.set(String::new());
                    }
                },
            }
            button {
                r#type:"button",
                disabled:busy() || !eligible,
                onclick:move |_| {
                    if busy() || !eligible { return; }
                    let endpoint = endpoint.clone();
                    let change = TransferWorkspaceLeadership {
                        expected_revision: revision,
                        server_id: selected(),
                    };
                    busy.set(true);
                    error.set(String::new());
                    spawn(async move {
                        let result = async {
                            let response = request(reqwest::Method::POST, &endpoint)?
                                .timeout(std::time::Duration::from_secs(12))
                                .json(&change)
                                .send().await.map_err(|_| "Cannot reach the server.".to_owned())?;
                            if response.status().is_success() {
                                Ok(())
                            } else {
                                decode::<serde_json::Value>(response).await.map(|_| ())
                            }
                        }.await;
                        busy.set(false);
                        match result {
                            Ok(()) => onchanged.call(()),
                            Err(message) => error.set(message),
                        }
                    });
                },
                {tr("Confirm transfer")}
            }
            if !error.read().is_empty() {
                p {class:"access-error",role:"alert",{tr_text(error.read().as_str())}}
            }
        }
    }
}

#[component]
fn VoterReplacementSetup(endpoint: String, candidates: Vec<(String, String)>) -> Element {
    let mut policy = use_signal(|| None::<WorkspaceVoterReplacement>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let load_url = endpoint.clone();
    use_resource(move || {
        let url = load_url.clone();
        async move {
            match get::<WorkspaceVoterReplacement>(&url).await {
                Ok(saved) => policy.set(Some(saved)),
                Err(message) => error.set(message),
            }
        }
    });
    let mut options = candidates;
    if let Some(saved) = policy.read().as_ref() {
        for id in &saved.standby_ids {
            if !options.iter().any(|(candidate, _)| candidate == id) {
                options.push((id.clone(), id.clone()));
            }
        }
    }
    rsx! {
        details {
            summary {{tr("Automatic voter replacement")}}
            if let Some(saved) = policy() {
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        let Some(update) = policy() else { return; };
                        if busy() { return; }
                        busy.set(true);
                        error.set(String::new());
                        let endpoint = endpoint.clone();
                        spawn(async move {
                            let result = async {
                                let response = request(reqwest::Method::PUT, &endpoint)?
                                    .timeout(std::time::Duration::from_secs(8))
                                    .json(&update)
                                    .send().await.map_err(|_| "Cannot reach the server.".to_owned())?;
                                decode::<WorkspaceVoterReplacement>(response).await
                            }.await;
                            busy.set(false);
                            match result {
                                Ok(saved) => policy.set(Some(saved)),
                                Err(message) => error.set(message),
                            }
                        });
                    },
                    label {
                        {tr("Offline interval in seconds")}
                        input {r#type:"number", min:"10", max:"3600", required:true,
                            disabled:busy(), value:"{saved.offline_after_secs}",
                            oninput:move |event| {
                                if let Ok(seconds) = event.value().parse()
                                    && let Some(policy) = policy.write().as_mut()
                                {
                                    policy.offline_after_secs = seconds;
                                }
                            },
                        }
                    }
                    p {class:"form-help",{tr("Select standby servers in order of preference. Clear the list to disable replacement.")}}
                    for (id, name) in options {
                        {
                            let rank = saved.standby_ids.iter().position(|selected| selected == &id);
                            rsx! {
                                label {class:"toggle-field",key:"{id}",
                                    input {r#type:"checkbox", checked:rank.is_some(),
                                        disabled:busy() || (rank.is_none() && saved.standby_ids.len() >= 8),
                                        onchange:move |event| {
                                            if let Some(policy) = policy.write().as_mut() {
                                                if event.checked() && !policy.standby_ids.contains(&id) {
                                                    policy.standby_ids.push(id.clone());
                                                } else if !event.checked() {
                                                    policy.standby_ids.retain(|candidate| candidate != &id);
                                                }
                                            }
                                        },
                                    }
                                    span {
                                        if let Some(rank) = rank {
                                            {format!("{}. ", rank + 1)}
                                        }
                                        "{name}"
                                    }
                                }
                            }
                        }
                    }
                    button {r#type:"submit",disabled:busy(),{tr("Save replacement policy")}}
                }
            }
            if !error.read().is_empty() {
                p {class:"access-error",role:"alert",{tr_text(error.read().as_str())}}
            }
        }
    }
}
