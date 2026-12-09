use super::{decode, request, server_label};
use crate::localization::{tr, tr_text, trf};
use acheflow_media_api::server_membership::{
    ServerConnection, SetWorkspaceVoters, WorkspaceVoters,
};
use dioxus_native::prelude::*;
use std::collections::BTreeSet;

#[component]
pub(super) fn WorkspaceGroups(
    local_id: String,
    connection: ServerConnection,
    edit_endpoint: Option<String>,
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
        details {
            summary {{tr("Active workspace groups")}}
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
                                if let Some(endpoint) = &edit_endpoint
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
