mod bindings;

use super::{get, request};
use crate::{
    localization::{tr, tr_text, trf},
    server_settings::ActionButton,
};
use acheflow_media_api::server_workspace::{
    ApplyProjectCopy, ProjectCopyRequest, ProjectCopySummary, ProjectSourceBinding,
    ProjectTransferReview, SavedProject,
};
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn ProjectCopies(
    endpoint: String,
    connected: bool,
    local_project: SavedProject,
    onchanged: Callback<()>,
) -> Element {
    let mut review = use_signal(|| None::<ProjectTransferReview>);
    let mut copies = use_signal(Vec::<ProjectCopySummary>::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<&'static str>);
    let mut revision = use_signal(|| 0u64);
    let mut editing = use_signal(|| None::<String>);
    let transfer_url = format!("{endpoint}/project-transfer");
    let list_url = format!("{endpoint}/project-copies");
    let local_revision = local_project.revision;
    use_resource(move || {
        revision();
        let url = list_url.clone();
        async move {
            match get::<Vec<ProjectCopySummary>>(&url).await {
                Ok(list) => copies.set(list),
                Err(message) => error.set(Some(message)),
            }
        }
    });
    let inspect_url = transfer_url.clone();
    let mut inspect = move || {
        busy.set(true);
        review.set(None);
        notice.set(None);
        error.set(None);
        let url = inspect_url.clone();
        spawn(async move {
            match get(&url).await {
                Ok(result) => review.set(Some(result)),
                Err(message) => error.set(Some(message)),
            }
            busy.set(false);
        });
    };
    let mut mutate = move |url: String, data: serde_json::Value, success: &'static str| {
        if busy() {
            return;
        }
        busy.set(true);
        error.set(None);
        notice.set(None);
        review.set(None);
        spawn(async move {
            match post(&url, data).await {
                Ok(()) => {
                    editing.set(None);
                    notice.set(Some(success));
                    *revision.write() += 1;
                }
                Err(message) => error.set(Some(message)),
            }
            onchanged.call(());
            busy.set(false);
        });
    };
    let current = review();
    let saved = copies();
    rsx! {
        div {class:"access-device-row",
            div {class:"access-device-copy",
                strong {{tr("Project copies")}}
                if connected {
                    ActionButton {disabled:busy(), onclick:move |_|inspect(), {tr("Review coordinator project")}}
                }
                if let Some(review) = current {
                    div {
                        strong {{trf("{0} · revision {1}", &[&review.project.name, &review.transfer.source_revision])}}
                        if !review.scenes.is_empty() {
                            p {{trf("Scenes · {0}", &[&review.scenes.join(", ")])}}
                        }
                        if !review.sources.is_empty() {
                            p {{trf("Sources · {0}", &[&review.sources.join(", ")])}}
                        }
                        if !review.missing_bindings.is_empty() {
                            p {class:"form-help", {trf("Local bindings needed · {0}", &[&review.missing_bindings.join(", ")])}}
                        }
                        if let Some(rules) = review.executor_rules {
                            details {
                                summary {{tr("Shared executor rules")}}
                                super::executor_rules::RulesSummary {rules}
                            }
                        }
                        ActionButton {disabled:busy() || !connected || review.transfer.target_revision != local_revision,
                            onclick:move |_|mutate(transfer_url.clone(), serde_json::json!(&review.transfer), "Project copy saved"),
                            {tr("Save copy here")}
                        }
                    }
                }
                for copy in saved {
                    {
                        let same_project = local_project.summary.as_ref().is_none_or(|active| active.target() == copy.project.target());
                        let target = ProjectCopyRequest {
                            workspace_id: copy.project.id.clone(),
                            project_id: copy.project.project_id.clone(),
                            copy_revision: copy.revision,
                            target_revision: local_revision,
                        };
                        let restore = serde_json::json!(&target);
                        let id = format!("{}/{}", copy.project.id, copy.project.project_id);
                        let open = editing.read().as_deref() == Some(id.as_str());
                        let restore_url = format!("{endpoint}/project-copies/restore");
                        let apply_url = format!("{endpoint}/project-copies/apply");
                        let apply_target = target.clone();
                        rsx! {
                            div {key:"{copy.project.id}/{copy.project.project_id}", class:"access-device-row",
                                div {class:"access-device-copy",
                                    strong {"{copy.project.name}"}
                                    p {{trf("Saved copy {0} · source revision {1}", &[&copy.revision, &copy.source_revision])}}
                                    div {class:"row",
                                        if same_project {
                                            ActionButton {disabled:busy(), expanded:Some(open),
                                                onclick:move |_|editing.set((!open).then(|| id.clone())),
                                                {tr(if open {"Close local bindings"} else {"Configure local bindings"})}
                                            }
                                        }
                                        if copy.can_restore {
                                            ActionButton {disabled:busy(),
                                                onclick:move |_|mutate(restore_url.clone(), restore.clone(), "Previous copy restored"),
                                                {tr("Restore previous copy")}
                                            }
                                        }
                                    }
                                    if open && same_project {
                                        bindings::BindingEditor {
                                            key:"{copy.project.id}:{copy.revision}:{local_revision}",
                                            endpoint:endpoint.clone(),
                                            target,
                                            busy:busy(),
                                            onapply:move |bindings:Vec<ProjectSourceBinding>| mutate(
                                                apply_url.clone(),
                                                serde_json::json!(ApplyProjectCopy {
                                                    workspace_id:apply_target.workspace_id.clone(),
                                                    project_id:apply_target.project_id.clone(),
                                                    copy_revision:apply_target.copy_revision,
                                                    target_revision:apply_target.target_revision,
                                                    bindings,
                                                }),
                                                "Project copy applied",
                                            ),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(message) = notice() {
                    p {class:"form-help", role:"status", {tr(message)}}
                }
                if let Some(message) = error() {
                    p {class:"access-error", role:"alert", {tr_text(message)}}
                }
            }
        }
    }
}

async fn post(endpoint: &str, data: serde_json::Value) -> Result<(), String> {
    let response = request(reqwest::Method::POST, endpoint)?
        .timeout(Duration::from_secs(8))
        .json(&data)
        .send()
        .await
        .map_err(|_| "Cannot reach the server.")?;
    if response.status().is_success() {
        return Ok(());
    }
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    Err(body["error"]["message"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .unwrap_or("Server access request failed.")
        .into())
}
