use crate::localization::{tr, tr_text, trf};
use crate::project::Workspace;
use acheflow_media_api::server_workspace::{ImportWorkspace, WorkspaceState};
use dioxus_native::prelude::*;

async fn decode(response: reqwest::Response) -> Result<WorkspaceState, String> {
    if !response.status().is_success() {
        let value: serde_json::Value = response.json().await.unwrap_or_default();
        return Err(value["error"]
            .as_str()
            .or_else(|| value["error"]["message"].as_str())
            .unwrap_or("Could not access the saved server workspace.")
            .into());
    }
    let state: WorkspaceState = response
        .json()
        .await
        .map_err(|_| "Invalid server workspace response.")?;
    state.validate_identity()?;
    Ok(state)
}
pub(crate) async fn fetch(workspace: &Workspace) -> Result<WorkspaceState, String> {
    let url = crate::media::server_url(workspace, "/api/workspace")?;
    decode(
        crate::server_access::request(reqwest::Method::GET, &url)?
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .map_err(|_| "Cannot reach the workspace server.")?,
    )
    .await
}
async fn save(pending: &Pending) -> Result<WorkspaceState, String> {
    let workspace = &pending.workspace;
    let url = crate::media::server_url(workspace, "/api/workspace/import")?;
    let saved = decode(
        crate::server_access::request(reqwest::Method::POST, &url)?
            .json(&ImportWorkspace {
                expected_revision: pending.revision,
                expected_project: pending.expected_project.clone(),
                workspace: workspace.server_configuration(),
            })
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .map_err(|_| "Cannot save the workspace on this server.")?,
    )
    .await?;
    if saved
        .workspace
        .as_ref()
        .is_none_or(|w| !w.same_project(workspace))
    {
        return Err("The server returned a different project.".into());
    }
    Ok(saved)
}
fn same_configuration(local: &Workspace, saved: &Workspace) -> bool {
    use acheflow_media_api::server_workspace::fingerprint;
    matches!((fingerprint(local), fingerprint(saved)), (Ok(a), Ok(b)) if a == b)
}

#[derive(Clone)]
struct Pending {
    expected_project: Option<acheflow_media_api::server_workspace::ProjectTarget>,
    workspace: Workspace,
    revision: u64,
}
#[component]
pub(crate) fn SavedWorkspace(mut project: Signal<Workspace>, open: Signal<bool>) -> Element {
    let mut state = use_signal(|| None::<WorkspaceState>);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut pending = use_signal(|| None::<Pending>);
    let mut deleting = use_signal(|| false);
    let mut notice = use_signal(String::new);
    let mut refresh = use_signal(|| 0u64);
    let target = use_memo(move || crate::media::server_url(&project.read(), "/api/workspace"));
    use_resource(move || {
        let target = target();
        let opened = open();
        let _ = refresh();
        state.set(None);
        deleting.set(false);
        pending.set(None);
        async move {
            if !opened {
                return;
            }
            let workspace = project.peek().clone();
            let result = fetch(&workspace).await;
            if target != crate::media::server_url(&project.peek(), "/api/workspace") {
                return;
            }
            match result {
                Ok(result) => {
                    state.set(Some(result));
                }
                Err(e) => error.set(e),
            }
        }
    });
    if state
        .read()
        .as_ref()
        .is_some_and(|snapshot| snapshot.infrastructure_only)
    {
        return rsx! {p {class:"form-help",{tr("This server only coordinates the network. Select a studio server to save a workspace.")}}};
    }
    let allowed = state.read().is_some()
        && [
            acheflow_media_api::access::Permission::WorkspaceManage,
            acheflow_media_api::access::Permission::ScenesManage,
            acheflow_media_api::access::Permission::MediaManage,
            acheflow_media_api::access::Permission::ExtensionsConfigure,
            acheflow_media_api::access::Permission::ExtensionsRun,
        ]
        .into_iter()
        .all(crate::server_access::allows);
    rsx! {section {class:"panel server-workspace-card",div {class:"panel-heading",div {h3 {{tr("Saved on the server")}}p {if let Some(summary)=state.read().as_ref().and_then(|s|s.summary.as_ref()) {"{summary.name}"}else if state.read().is_some(){{tr("No workspace saved yet")}}else{{tr("Loading server workspace…")}}}}
            if let Some(state)=state.read().as_ref(){span {class:"badge",{trf("Revision {0}", &[&state.revision])}}}
        }
        div {class:"padded",
            p {class:"form-help",{tr("Save this local workspace on the connected server. Your local copy and account authorizations stay on this device. Nothing starts automatically.")}}
            if deleting() {
                p {role:"alert",{tr("Delete the saved workspace from this server? Local projects will be kept. This cannot be undone.")}}
                div {class:"row",
                    crate::server_settings::ActionButton {class:"access-revoke",disabled:busy(),onclick:move |_|{
                        if *busy.peek(){return;}
                        let Ok(url)=target() else{return};
                        let Some(saved)=state.peek().clone() else{return};
                        let Some(summary)=saved.summary else{return};
                        if !summary.target().matches(&project.peek()){return;}
                        busy.set(true);
                        error.set(String::new());
                        spawn(async move {
                            let result=async {
                                let response=crate::server_access::request(reqwest::Method::DELETE,&url)?
                                    .json(&serde_json::json!({"server_id":saved.server_id,"expected_revision":saved.revision,"expected_project":summary.target()}))
                                    .timeout(std::time::Duration::from_secs(10)).send().await.map_err(|_|"Cannot reach the workspace server.")?;
                                decode(response).await
                            }.await;
                            busy.set(false);
                            deleting.set(false);
                            if target()!=Ok(url){return;}
                            match result {
                                Ok(snapshot)=>{
                                    if let Some(sync)=try_consume_context::<crate::workspace_sync::WorkspaceSync>() {sync.local();}
                                    state.set(Some(snapshot));notice.set("Server copy deleted.".into());
                                }
                                Err(e)=>{error.set(e);*refresh.write()+=1;}
                            }
                        });
                    },{tr("Confirm deletion")}}
                    crate::server_settings::ActionButton {disabled:busy(),onclick:move |_|deleting.set(false),{tr("Cancel")}}
                }
            } else if let Some(review)=pending.read().as_ref(){
                p {{trf("Save ‘{0}’ as the server workspace? This replaces its saved configuration.", &[&review.workspace.name])}}
                div {class:"row",crate::server_settings::ActionButton {class:"primary",disabled:busy(),onclick:move |_|{
                    let Some(review)=pending.peek().clone()else{return;};let owner=target();busy.set(true);error.set(String::new());
                    spawn(async move {
                        let result=save(&review).await;
                        if owner!=crate::media::server_url(&project.peek(),"/api/workspace"){busy.set(false);return;}
                        match result {
                            Ok(saved)=>{
                                if let Some(sync)=try_consume_context::<crate::workspace_sync::WorkspaceSync>() {sync.applied(&review.workspace,saved.revision);}
                                if project.peek().same_project(&review.workspace) && same_configuration(&project.peek(), &review.workspace){project.write().edit_revision=saved.revision;}
                                state.set(Some(saved));notice.set("Workspace saved on the server. Activate workspace sources when ready.".into());
                            },
                            Err(e)=>{error.set(e);*refresh.write()+=1;}
                        }
                        pending.set(None);busy.set(false);
                    });
                },if busy(){{tr("Saving…")}}else{{tr("Save to server")}}}
                crate::server_settings::ActionButton {disabled:busy(),onclick:move |_|pending.set(None),{tr("Cancel")}}}
            }else {div {class:"row",crate::server_settings::ActionButton {disabled:busy() || !allowed,onclick:move |_|{if let Some(state)=state.peek().as_ref() {
                    error.set(String::new());
                    if state.workspace.as_ref().is_some_and(|saved| same_configuration(&project.peek(), saved)) {
                        notice.set("No changes to save. This workspace matches the server copy.".into());
                        return;
                    }
                    pending.set(Some(Pending {workspace:project.peek().clone(),revision:state.revision,expected_project:state.summary.as_ref().map(|s|s.target())}));
                    notice.set(String::new());
                }},{tr("Save this workspace to server")}}
                if allowed && state.read().as_ref().and_then(|s|s.summary.as_ref()).is_some_and(|s|s.target().matches(&project.read())) {
                    crate::server_settings::ActionButton {class:"access-revoke",disabled:busy(),onclick:move |_|{notice.set(String::new());error.set(String::new());deleting.set(true);},{tr("Delete server copy")}}
                }
            }}
            if !error.read().is_empty(){p {role:"alert",class:"field-error",{tr_text(error())}}}
            if !notice.read().is_empty(){p {role:"status",class:"form-help",{tr_text(notice())}}}
        }
    }}
}

#[test]
fn server_save_compares_configuration_without_client_address_or_revision() {
    let saved = Workspace::default();
    let mut local = saved.clone();
    local.server_url = "https://studio.example".into();
    local.edit_revision += 1;
    assert!(same_configuration(&local, &saved));
    local.name.push_str(" edited");
    assert!(!same_configuration(&local, &saved));
}
