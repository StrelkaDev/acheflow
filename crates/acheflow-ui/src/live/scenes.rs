use super::*;

#[component]
pub(super) fn Scenes(mut project: Signal<Workspace>, visible: bool) -> Element {
    let mut selected = use_signal(|| None::<u32>);
    let mut selected_layer = use_signal(|| None::<u64>);
    let histories = use_scene_histories(project);
    let telemetry = try_consume_context::<crate::scene_preview::IndicatorTelemetry>();
    use_effect(use_reactive((&visible,), move |(visible,)| {
        let workspace = project.read();
        let current = workspace
            .scenes
            .iter()
            .find(|scene| Some(scene.id) == selected())
            .or_else(|| workspace.scenes.first());
        let needed = visible
            && current.is_some_and(|scene| {
                crate::scene_preview::scene_has_audio_indicator(&workspace, scene)
            });
        if let Some(mut telemetry) = telemetry
            && *telemetry.0.peek() != needed
        {
            telemetry.0.set(needed);
        }
    }));
    let workspace = project.read();
    let current = workspace
        .scenes
        .iter()
        .find(|s| Some(s.id) == selected())
        .or_else(|| workspace.scenes.first());
    let editor = current.map(|scene| (scene.id, histories.get(&workspace, scene.id)));
    rsx! {
        div {class:"page-heading scene-page-heading",div {h1 {{tr("Scenes")}}}div {class:"row",for o in Orientation::ALL{button {onclick:move |_|{let id=project.write().add_scene(o);project.write().migrate_spatial();selected.set(Some(id));},{match o {
            Orientation::Horizontal => tr("+ Horizontal scene"),
            Orientation::Vertical => tr("+ Vertical scene"),
        }}}}}}
        div {class:"scene-list",for s in project.read().scenes.clone(){button {class:if current.as_ref().is_some_and(|c|c.id==s.id){"selected"}else{""},onclick:move |_|{selected.set(Some(s.id));selected_layer.set(None);},"{s.name} / "{tr(s.orientation.label())}}}}
        if let Some((scene_id,history))=editor {
            SceneEditor {key:"{scene_id}",project,scene_id,selected_layer,visible,history}
        }else{div {class:"panel empty-state",h3 {{tr("Create your first scene")}}p {{tr("Horizontal and vertical scenes inherit their respective base canvas size.")}}}}
    }
}

#[derive(Clone, Copy)]
pub(super) struct SceneHistories {
    owner: dioxus_core::ScopeId,
    entries: CopyValue<
        std::collections::HashMap<(String, String, u32), Signal<crate::scene_canvas::SceneHistory>>,
    >,
}

impl SceneHistories {
    pub(super) fn get(
        mut self,
        workspace: &Workspace,
        scene_id: u32,
    ) -> Signal<crate::scene_canvas::SceneHistory> {
        let key = (workspace.id.clone(), workspace.server_url.clone(), scene_id);
        *self.entries.write().entry(key).or_insert_with(|| {
            Signal::new_in_scope(crate::scene_canvas::SceneHistory::default(), self.owner)
        })
    }
}

pub(super) fn use_scene_histories(project: Signal<Workspace>) -> SceneHistories {
    let local = SceneHistories {
        owner: dioxus_core::current_scope_id(),
        entries: use_hook(|| CopyValue::new(Default::default())),
    };
    let shared = try_consume_context::<SceneHistories>();
    let mut histories = shared.unwrap_or(local);
    use_effect(move || {
        if shared.is_some() {
            return;
        }
        let workspace = project.read();
        histories
            .entries
            .write()
            .retain(|(id, server, scene_id), history| {
                let keep = *id == workspace.id
                    && *server == workspace.server_url
                    && workspace.scenes.iter().any(|scene| scene.id == *scene_id);
                if !keep {
                    history.manually_drop();
                }
                keep
            });
    });
    histories
}
#[component]
fn SceneEditor(
    mut project: Signal<Workspace>,
    scene_id: u32,
    selected_layer: Signal<Option<u64>>,
    visible: bool,
    mut history: Signal<crate::scene_canvas::SceneHistory>,
) -> Element {
    let client = use_context::<LiveClient>();
    let workspace = project.read();
    let Some(scene) = workspace.scenes.iter().find(|scene| scene.id == scene_id) else {
        return rsx! {};
    };
    let orientation = scene.orientation;
    let base = &workspace.stream(orientation).base;
    rsx! {
        section {class:"panel scene-editor-panel",
            div {class:"scene-metadata",
                CommittedName {label:tr("Scene name"),value:scene.name.clone(),change:move |name:String|{
                    if let Some(scene)=project.write().scenes.iter_mut().find(|scene|scene.id==scene_id)
                        && scene.name!=name {
                        let previous=std::mem::replace(&mut scene.name,name.clone());
                        history.write().record_name(scene_id,previous,name);
                    }
                }}
                span {class:"form-help","{base.width} × {base.height} / "{tr(orientation.label())}}
                div {class:"row scene-actions",
                    crate::scene_canvas::HistoryControls {project,history}
                    SaveSceneButton {scene_id}
                    button {disabled:(client.busy)() || (client.scoped_pending)() || scene_on_air(client,scene_id).is_some(),
                        title:if scene_on_air(client,scene_id).is_some() {"Switch away from this scene or stop its format before deleting it."} else {"Delete scene"},
                        onclick:move |_|client.remove_scene(scene_id),{tr("Delete scene")}}
                }
            }
            crate::spatial_editor::SpatialEditor {project,scene_id,history,visible,
                PrimaryViewportEditor {project,scene_id,orientation,selected_layer,visible,history}
            }
        }
    }
}

#[component]
pub(crate) fn PrimaryViewportEditor(
    project: Signal<Workspace>,
    scene_id: u32,
    orientation: Orientation,
    mut selected_layer: Signal<Option<u64>>,
    visible: bool,
    history: Signal<crate::scene_canvas::SceneHistory>,
) -> Element {
    let target = crate::layer_editor::LayerTarget {
        scene: scene_id,
        viewport: None,
    };
    rsx! {
        div {class:"panel-heading",h3 {{tr("Primary viewport content")}}}
        Canvas {project,scene_id:Some(scene_id),orientation:orientation,editable:true,live_images:visible,selection:Some(selected_layer),history:Some(history)}
        p {class:"form-help padded",{tr("Drag a corner to resize. Hold Shift for the layer ratio or Shift + Option/Alt for the source ratio. The 2D canvas snaps to its edges.")}}
        div {class:"panel-heading",h3 {{tr("Add a source layer")}}}
        div {class:"row padded",for source in project.read().sources.iter().filter(|s|!s.kind.is_audio_only()).cloned().collect::<Vec<_>>() {
            ActionButton {class:"add-scene-layer",onclick:move |_|{
                if let Some(id)=crate::layer_editor::add_layer(project,target,source.id,history){selected_layer.set(Some(id));}
            },"+ {source.name}"}
        }if project.read().sources.is_empty(){p {{tr("Add a video source or overlay in Live / Sources.")}}}}
        div {class:"panel-heading",h3 {{tr("Primary viewport layers")}}}
        LayerEditor {project,scene_id,selection:selected_layer,history:Some(history)}
    }
}
