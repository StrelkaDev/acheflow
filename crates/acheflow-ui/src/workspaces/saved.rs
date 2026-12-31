//! Inspect saved server projects without replacing the running production.
use super::*;
use crate::server_access::{decode, request};
use acheflow_media_api::{
    access::{Permission as P, Session},
    projects::{ProjectAction as Action, ProjectResult},
};

async fn send(url: String, action: Action) -> Result<ProjectResult, String> {
    decode(
        request(reqwest::Method::POST, &format!("{url}/api/projects"))?
            .timeout(std::time::Duration::from_secs(10))
            .json(&action)
            .send()
            .await
            .map_err(|_| "Cannot reach the server.")?,
    )
    .await
}

async fn activate(url: String, actor: Session, opened: Workspace) -> Result<(), String> {
    use acheflow_media_api::server_workspace::{ImportWorkspace, WorkspaceState};
    let current: WorkspaceState =
        crate::server_access::get(&format!("{url}/api/workspace")).await?;
    if current.server_id != actor.server_id
        || current
            .summary
            .as_ref()
            .is_some_and(|s| s.project_id != actor.project_id)
    {
        return Err("The network project changed. Reopen the workspace list.".into());
    }
    let fresh = send(
        url.clone(),
        Action::Open {
            project_id: opened.project_id.clone(),
        },
    )
    .await?;
    if !fresh.projects.first().is_some_and(|row| row.editable)
        || fresh.workspace.as_ref() != Some(&opened)
    {
        return Err("The network project changed. Reopen the workspace list.".into());
    }
    let request_body = ImportWorkspace {
        expected_project: current.summary.map(|s| s.target()),
        expected_revision: current.revision,
        workspace: opened,
    };
    let _: WorkspaceState = decode(
        request(
            reqwest::Method::POST,
            &format!("{url}/api/workspace/import"),
        )?
        .json(&request_body)
        .send()
        .await
        .map_err(|_| "Cannot reach the server.")?,
    )
    .await?;
    Ok(())
}

#[component]
pub(super) fn SavedProjects(url: String, actor: Session) -> Element {
    let sync = use_context::<crate::workspace_sync::WorkspaceSync>();
    let address = url.clone();
    let base = url.clone();
    let mut list = use_signal(|| None);
    let mut refresh = use_signal(|| 0u64);
    use_resource(move || {
        refresh();
        let base = base.clone();
        async move {
            loop {
                list.set(Some(send(base.clone(), Action::List).await));
                crate::scene_preview::pause(3000).await;
            }
        }
    });
    let mut name = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(String::new);
    let mut opened = use_signal(|| None::<Workspace>);
    let mut editable = use_signal(|| false);
    let mut settings = use_signal(String::new);
    let run = use_callback(move |action: Action| {
        if *busy.peek() {
            return;
        }
        let base = url.clone();
        busy.set(true);
        notice.set(String::new());
        spawn(async move {
            match send(base, action).await {
                Ok(response) => {
                    let can_edit = response.projects.first().is_some_and(|p| p.editable);
                    if let Some(w) = response.workspace {
                        editable.set(can_edit);
                        settings.set(w.project.settings.to_string());
                        opened.set(Some(w));
                    } else {
                        opened.set(None);
                        refresh += 1;
                        name.set(String::new());
                    }
                }
                Err(message) => notice.set(message),
            }
            busy.set(false);
        });
    });
    let rows = list.read();
    let Some(result) = rows.as_ref() else {
        return rsx! {};
    };
    let data = match result {
        Ok(data) => data,
        Err(message) => return rsx! {p{role:"alert","{message}"}},
    };
    let ready = crate::server_settings::ready_services();
    let create = actor.device.permissions.contains(&P::ServerConfigure)
        && P::WORKSPACE_MANAGEMENT
            .iter()
            .all(|p| actor.device.permissions.contains(p));
    rsx! {
        section{class:"local-projects",h3{{tr("Saved server projects")}}
            div{class:"project-tabs",
                for row in &data.projects {
                    button{disabled:busy()||!row.availability.blockers.is_empty(),
                        onclick:{let project_id=row.project_id.clone();move |_|run.call(Action::Open{project_id:project_id.clone()})},
                        "{row.name} · {row.type_id}"
                        for reason in row.availability.blockers.iter().chain(&row.availability.missing_optional){small{"{reason}"}}
                    }
                }
            }
            if let Some(w)=opened().filter(|w|data.projects.iter().any(|row|row.project_id==w.project_id && (!editable()||row.editable) && row.availability.blockers.is_empty())){
                h3{"{w.name} · {w.project.type_id}"}
                small{"{w.project_id} · {w.edit_revision}"}
                if editable() && actor.project_id!=w.project_id {
                    if P::WORKSPACE_MANAGEMENT.iter().all(|p|actor.device.permissions.contains(p)){
                        button{disabled:busy()||serde_json::from_str::<serde_json::Value>(&settings()).ok().as_ref()!=Some(&w.project.settings),
                            onclick:{let w=w.clone();let actor=actor.clone();move |_|{
                                let task=activate(address.clone(),actor.clone(),w.clone());
                                busy.set(true);
                                spawn(async move{
                                    match task.await{Ok(())=>{opened.set(None);sync.begin_selection(true)},Err(e)=>notice.set(e)}
                                    busy.set(false);
                                });
                            }},{tr("Make active on server")}}
                    }
                    label{class:"field",span{{tr("Project settings (JSON)")}}input{value:settings(),oninput:move|e|settings.set(e.value())}}
                    button{disabled:busy(),onclick:move |_|{
                        let mut draft=w.clone();
                        match serde_json::from_str(&settings()){
                            Ok(value)=>{draft.project.settings=value;run.call(Action::Save{workspace:Box::new(draft)})},
                            Err(e)=>notice.set(e.to_string())
                        }
                    },{tr("Save")}}
                }else{p{"{w.project.settings}"}}
            }
            if create{
                label{class:"field",span{{tr("Project name")}}input{value:name(),maxlength:80,oninput:move|e|name.set(e.value())}}
                div{class:"project-tabs",for ty in &data.types{
                    button{disabled:busy()||name.read().trim().is_empty()||!ty.required.is_subset(&ready),
                        onclick:{let id=ty.id.clone();move |_|run.call(Action::Create{name:name().trim().into(),type_id:id.clone(),owner:None})},
                        {tr("Create project")} " · {ty.id}"
                        for service in &ty.required {small{{tr("Required service")} " · {service}" if !ready.contains(service){" ×"}}}
                    }
                }}
            }
            if !notice.read().is_empty(){p{role:"alert","{notice}"}}
        }
    }
}
