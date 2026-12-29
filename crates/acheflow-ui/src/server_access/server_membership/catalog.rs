use super::*;
use crate::project::{Orientation, Workspace};
use acheflow_media_api::server_workspace::{
    CatalogOperation as Op, CatalogPreview, CatalogRequest, PreviewRequest, ProjectCatalog,
    ProjectId, ProjectSourceBinding, StopPreview,
};

async fn send(endpoint: &str, workspace: String, operation: Op) -> Result<ProjectCatalog, String> {
    let response = request(reqwest::Method::POST, endpoint)?
        .timeout(Duration::from_secs(25))
        .json(&CatalogRequest {
            version: 1,
            workspace_id: workspace.clone(),
            operation,
        })
        .send()
        .await
        .map_err(|_| "Cannot reach the server.")?;
    let result: ProjectCatalog = decode(response).await?;
    if result.version != 1 || result.workspace_id != workspace {
        return Err("Workspace changed.".into());
    }
    Ok(result)
}

#[component]
pub(super) fn Projects(
    endpoint: String,
    workspace: String,
    installed: ProjectId,
    revision: u64,
) -> Element {
    let mut catalog = use_signal(|| None::<ProjectCatalog>);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let mut draft = use_signal(Workspace::default);
    let mut editing = use_signal(|| None::<u32>);
    let dirty = use_memo(move || {
        let data = catalog.read();
        let Some(edit) = data.as_ref().and_then(|d| d.selected.as_ref()) else {
            return false;
        };
        let w = draft.read();
        w.name != edit.project.name || w.scenes != edit.project.scenes
    });
    let base_url = endpoint
        .strip_suffix("/api/server-membership/project-catalog")
        .map(str::to_owned);
    let preview_url = endpoint.clone();
    let preview_workspace = workspace.clone();
    let preview = Callback::new(move |scene: Option<u32>| {
        if *busy.peek() {
            return;
        }
        let Some(data) = catalog() else {
            return;
        };
        let url = preview_url.clone();
        let workspace_id = preview_workspace.clone();
        busy.set(true);
        error.set(None);
        spawn(async move {
            let result = change_preview(&url, workspace_id, data, scene).await;
            match result {
                Ok(pin) => {
                    if let Some(current) = catalog.write().as_mut() {
                        current.preview = pin;
                    }
                }
                Err(message) => error.set(Some(message)),
            }
            busy.set(false);
        });
    });
    let run = Callback::new(move |op: Op| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        error.set(None);
        let url = endpoint.clone();
        let id = workspace.clone();
        spawn(async move {
            match send(&url, id, op).await {
                Ok(data) => {
                    if let Some(selected) = &data.selected {
                        draft.set(selected.project.draft());
                    }
                    editing.set(None);
                    catalog.set(Some(data));
                }
                Err(message) => error.set(Some(message)),
            }
            busy.set(false);
        });
    });
    let current = catalog();
    let stream_url = current.as_ref().and_then(|data| {
        let pin = data.preview.as_ref()?;
        Some(format!(
            "{}/api/live/preview/{}.jpg?workspace={}&run={}&mode=lossless",
            base_url.as_ref()?,
            pin.orientation.label().to_lowercase(),
            data.workspace_id,
            pin.run_id
        ))
    });
    rsx! {
        div {class:"form-section",
            strong {{tr("Shared projects")}}
            ActionButton {disabled:busy() || dirty(), onclick:move |_|run.call(Op::List), {tr("Refresh catalog")}}
            if let Some(data)=current {
                if !data.entries.iter().any(|e|e.project_id==installed) {
                    ActionButton {disabled:busy() || dirty(), onclick:move |_|run.call(Op::Publish{project_id:installed.clone(),local_revision:revision}),{tr("Publish local project")}}
                }
                for entry in data.entries {
                    ActionButton {key:"{entry.project_id}",disabled:busy() || dirty(), onclick:move |_|run.call(Op::Open{project_id:entry.project_id.clone()}),
                        {trf("{0} · revision {1}", &[&entry.name, &entry.revision])}
                    }
                }
                if let Some(pin)=&data.preview {
                    p {class:"form-help",{trf("Preview · {0} · revision {1}", &[&pin.name,&pin.revision])}}
                    if let Some(url)=stream_url {
                        div {class:"canvas-wrap",div {
                            class:if pin.orientation==Orientation::Vertical{"live-preview-frame portrait"}else{"live-preview-frame"},
                            style:format!("aspect-ratio: {} / {};",pin.base.width,pin.base.height),
                            crate::video_preview::VideoPreview {key:"{pin.run_id}",url,max_fps:Some(pin.fps)}
                        }}
                    }
                    ActionButton {disabled:busy(),onclick:move |_|preview.call(None),{tr("Stop shared preview")}}
                }
                if let Some(edit)=data.selected {
                    {
                    let ready=data.bindings.iter().all(|b|!b.required || b.selected.is_some());
                    rsx! {
                    div {
                        label {{tr("Project name")}
                            input {disabled:busy(), value:draft.read().name.clone(), oninput:move |event| draft.write().name=event.value()}
                        }
                        if !busy() {
                            div {class:"row",
                                for orientation in Orientation::ALL {
                                    ActionButton {onclick:move |_|{
                                        let id=draft.write().add_scene(orientation);
                                        editing.set(Some(id));
                                    },"+ "{tr(orientation.label())}}
                                }
                            }
                            for scene in draft.read().scenes.iter() {
                                {
                                    let scene_id=scene.id;
                                    rsx! {
                                        div {key:"{scene_id}", class:"row",
                                            ActionButton {onclick:move |_|editing.set(Some(scene_id)), "{scene.name}"}
                                            if data.preview.is_none() {
                                                ActionButton {disabled:dirty() || !ready,onclick:move |_|preview.call(Some(scene_id)),{trf("Preview {0}", &[&scene.name])}}
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(id)=editing() {
                                SharedScene {key:"{id}",project:draft,scene_id:id,ondelete:move |_|{
                                    draft.write().remove_scene(id);
                                    editing.set(None);
                                }}
                            }
                        }
                        for (index,binding) in data.bindings.iter().enumerate() {
                            if !binding.choices.is_empty() {
                                {
                                    let mut options=vec![("".to_string(),tr("Choose a local source").to_string())];
                                    options.extend(binding.choices.iter().map(|c|(c.id.to_string(),trf("{0} · source {1}", &[&c.name,&c.id]))));
                                    let disabled_options=data.bindings.iter().enumerate().filter(|(i,_)|*i!=index).filter_map(|(_,b)|b.selected.map(|id|id.to_string())).collect::<Vec<_>>();
                                    rsx! {
                                        KeyedPanelSelect {
                                            label:binding.source.name.clone(),
                                            value:binding.selected.map(|id|id.to_string()).unwrap_or_default(),
                                            options,disabled_options,
                                            onselect:move |value:String| {
                                                if !busy() && let Some(item)=catalog.write().as_mut().and_then(|c|c.bindings.get_mut(index)) {
                                                    item.selected=value.parse().ok();
                                                }
                                            },
                                        }
                                    }
                                }
                            }
                            if binding.required && binding.selected.is_none() {
                                p {class:"form-help",{trf("Local bindings needed · {0}", &[&binding.source.name])}}
                            }
                        }
                        ActionButton {disabled:busy() || !dirty(), onclick:move |_| {
                            if let Some(mut edit)=catalog().and_then(|c|c.selected) {
                                let w=draft.read();
                                edit.project.name.clone_from(&w.name);
                                edit.project.scenes.clone_from(&w.scenes);
                                edit.project.horizontal_scene=w.horizontal_scene;
                                edit.project.vertical_scene=w.vertical_scene;
                                run.call(Op::Save{expected_revision:edit.revision,project:Box::new(edit.project)});
                            }
                        },{tr("Save project")}}
                        if dirty() {
                            ActionButton {disabled:busy(),onclick:move |_|run.call(Op::Open{project_id:edit.project.project_id.clone()}),{tr("Discard changes")}}
                        }
                    }
                    }}
                }
            }
            if let Some(message)=error() {
                p {class:"form-help",{tr_text(&message)}}
            }
        }
    }
}

async fn change_preview(
    url: &str,
    workspace_id: String,
    data: ProjectCatalog,
    scene: Option<u32>,
) -> Result<Option<CatalogPreview>, String> {
    let post = |path: &str| {
        request(reqwest::Method::POST, &format!("{url}/{path}"))
            .map(|builder| builder.timeout(Duration::from_secs(60)))
    };
    if let Some(scene_id) = scene {
        let edit = data.selected.ok_or("Select a project.")?;
        let body = PreviewRequest {
            workspace_id,
            project_id: edit.project.project_id,
            revision: edit.revision,
            local_revision: data.local_revision,
            scene_id,
            bindings: data
                .bindings
                .into_iter()
                .map(|b| ProjectSourceBinding {
                    source_id: b.source.id,
                    local_source_id: b.selected,
                })
                .collect(),
        };
        let response = post("preview")?
            .json(&body)
            .send()
            .await
            .map_err(|_| "Cannot reach the server.")?;
        return decode(response).await.map(Some);
    }
    let run_id = data.preview.ok_or("Preview changed.")?.run_id;
    let response = post("stop")?
        .json(&StopPreview {
            workspace_id,
            run_id,
        })
        .send()
        .await
        .map_err(|_| "Cannot reach the server.")?;
    decode::<()>(response).await?;
    Ok(None)
}

#[component]
pub(super) fn SharedScene(
    mut project: Signal<Workspace>,
    scene_id: u32,
    ondelete: Callback<()>,
) -> Element {
    let history = use_signal(crate::scene_canvas::SceneHistory::default);
    let selected_layer = use_signal(|| None::<u64>);
    let workspace = project.read();
    let Some(scene) = workspace.scenes.iter().find(|s| s.id == scene_id) else {
        return rsx! {};
    };
    rsx! {
        section {class:"panel scene-editor-panel",
            label {{tr("Scene name")}
                input {value:"{scene.name}",oninput:move |event|{
                    if let Some(scene)=project.write().scenes.iter_mut().find(|s|s.id==scene_id){
                        scene.name=event.value();
                    }
                }}
            }
            div {class:"row scene-actions",
                crate::scene_canvas::HistoryControls {project,history}
                ActionButton {onclick:move |_|ondelete.call(()),{tr("Delete scene")}}
            }
            crate::live::PrimaryViewportEditor {project,scene_id,orientation:scene.orientation,selected_layer,history,visible:false}
        }
    }
}
