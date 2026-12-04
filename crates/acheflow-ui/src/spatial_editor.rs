use crate::localization::{tr, tr_text, trf};
use crate::{
    layer_editor::{LayerTarget, add_layer},
    project::Workspace,
    scene_canvas::SceneHistory,
    server_settings::ActionButton,
};
use acheflow_media_api::spatial::*;
use dioxus_native::prelude::*;
#[cfg(test)]
#[path = "float_input_tests.rs"]
mod tests;

#[component]
pub fn SpatialEditor(
    mut project: Signal<Workspace>,
    scene_id: u32,
    mut history: Signal<SceneHistory>,
    visible: bool,
    children: Element,
) -> Element {
    let height = project
        .read()
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .map(|s| project.read().stream(s.orientation).base.height)
        .unwrap_or(1080);
    let mut view = use_signal(|| crate::spatial_view::EditorView::new(height as f32));
    let mut visited = use_signal(std::collections::HashSet::<u64>::new);
    use_effect(move || {
        let selected = view.read().selected;
        if let Some(id) = selected
            && id != 0
        {
            let workspace = project.read();
            let exists = workspace
                .scenes
                .iter()
                .find(|scene| scene.id == scene_id)
                .and_then(|scene| scene.spatial.as_ref())
                .is_some_and(|spatial| spatial.objects.iter().any(|object| object.id == id));
            if !exists {
                view.write().selected = None;
            } else if !visited.peek().contains(&id) {
                visited.write().insert(id);
            }
        }
    });
    let mut content = use_signal(|| false);
    let workspace = project.read();
    let Some(scene) = workspace.scenes.iter().find(|s| s.id == scene_id) else {
        return rsx! {};
    };
    let base = workspace.stream(scene.orientation).base.clone();
    let orientation = scene.orientation;
    let Some(spatial) = scene.spatial.clone() else {
        return rsx! {p{class:"padded",{tr("This scene has no 3D container.")}}};
    };
    drop(workspace);
    let selected = view.read().selected;
    let camera_selected = selected == Some(0);
    let current = spatial
        .objects
        .iter()
        .find(|o| Some(o.id) == selected)
        .cloned();
    let primary = current
        .as_ref()
        .is_some_and(|o| matches!(o.kind, ObjectKind::Viewport { primary: true, .. }));
    rsx! {section{class:"spatial-editor",
            div{class:"editor-workspace",
                div{class:"editor-main",
                    div{class:"editor-tools",
                        div{class:"editor-tool-group",for tool in crate::spatial_view::Tool::ALL {button{class:if view.read().tool==tool{"selected"}else{""},"aria-pressed":(view.read().tool==tool).to_string(),onclick:move |_|view.write().tool=tool,{tr(tool.label())}}}}
                        div{class:"editor-tool-group",
                            button{title:tr("Frame selected (F)"),onclick:{let spatial=spatial.clone();move |_|{let transform=view.peek().selected_transform(&spatial).cloned();if let Some(t)=transform{view.write().frame(&t);}}},{tr("Frame")}}
                            button{class:if view.read().grid{"selected"}else{""},onclick:move |_|{let grid=view.peek().grid;view.write().grid= !grid;},{tr("Grid")}}
                            button{onclick:move |_|{let perspective=view.peek().perspective;view.write().perspective= !perspective;},if view.read().perspective{{tr("Perspective")}}else{{tr("Orthographic")}}}
                        }
                        div{class:"editor-tool-group",for (name,yaw,pitch) in [("Front",0.,0.),("Right",90.,0.),("Top",0.,-89.5)]{button{onclick:move |_|{let mut v=view.write();v.yaw=yaw;v.pitch=pitch;v.perspective=false;},{tr(name)}}}}
                    }
                    div{class:"editor-viewport",
                        crate::spatial_viewport::SpatialViewport{project,scene_id,orientation,view,camera_preview:false,history:Some(history)}
                        if visible && camera_selected {
                            CameraPreview {project,scene_id,orientation,camera:spatial.camera.clone()}
                        }
                    }
                    p{class:"editor-help",{tr("Click to select · Drag an axis · Empty space / Alt + drag: orbit · Shift + drag: pan / snap · Wheel: zoom · F: frame · G / R / S: tools · Esc: cancel")}}
                }
                aside{class:"spatial-hierarchy","aria-label":tr("Scene hierarchy"),
                    div{class:"hierarchy-title",strong{{tr("Scene collection")}}span{{trf("{0} objects", &[&spatial.objects.len()])}}}
                    ActionButton {class:if camera_selected {"hierarchy-item selected"}else{"hierarchy-item"},pressed:camera_selected,onclick:move |_|view.write().selected=Some(0),span{class:"object-type",{tr("CAM")}}span{{tr("Camera")}}small{{tr("Active")}}}
                    for object in &spatial.objects {button{key:"{object.id}",class:if selected==Some(object.id){"hierarchy-item selected"}else{"hierarchy-item"},onclick:{let id=object.id;move |_|view.write().selected=Some(id)},span{class:"object-type",match object.kind{ObjectKind::Viewport{..}=>"VP",_=>"MESH"}}span{"{object.name}"}if !object.visible{small{{tr("Hidden")}}}}}
                    div{class:"hierarchy-add",span{{tr("Add object")}}button{disabled:spatial.objects.len()>=32 || project.read().sources.len()>=8,onclick:move |_|{if let Some(id)=add_chat_object(&mut project.write(),scene_id,&mut history.write()){view.write().selected=Some(id);}},{tr("+ Chat")}}for kind in ["Viewport","Plane","Cube"]{button{disabled:spatial.objects.len()>=32,onclick:{let base=base.clone();move |_|{
                        edit_spatial(project,scene_id,history,|spatial|{
                            if spatial.objects.len()>=32{return;}
                            let id=crate::project::new_entity_id();let (kind_data,scale)=match kind{"Viewport"=>(ObjectKind::Viewport{primary:false,canvas:base.clone(),layers:vec![]},[base.width as f32/2.,base.height as f32/2.,1.]),"Plane"=>(ObjectKind::Plane{color:[0.9,0.3,0.05,1.]},[200.,200.,1.]),_=>(ObjectKind::Cube{color:[0.9,0.3,0.05,1.]},[150.;3])};
                            let transform=Transform{position:[0.,0.,100.],scale,..Default::default()};spatial.objects.push(SceneObject{id,name:format!("{kind} {}",spatial.objects.len()+1),visible:true,transform:transform.clone(),kind:kind_data});
                            let mut v=view.write();v.selected=Some(id);v.frame(&transform);
                        });
                    }},"+ "{tr(kind)}}}}
                }
            }
            section{class:"spatial-inspector","aria-label":tr("Selected object inspector"),
                div{class:"inspector-heading",strong{{tr("Inspector")}}span{{if camera_selected{tr("Camera · Active").to_owned()}else{current.as_ref().map(|o|o.name.clone()).unwrap_or_else(||tr("No selection").into())}}}}
                if camera_selected {CameraInspector{key:"camera-{scene_id}",project,scene_id,camera:spatial.camera.clone(),canvas_height:base.height as f32,history}}
                for object in spatial.objects.iter().filter(|o|visited.read().contains(&o.id)).cloned(){
                    div{key:"object-{object.id}",style:if selected==Some(object.id){"display:block"}else{"display:none"},ObjectInspector{project,scene_id,object:object.clone(),history}}
                }
                if selected.is_none(){p{class:"padded form-help",{tr("Select an object in the view or scene collection.")}}}
                if primary {div{class:"inspector-content-toggle",button{class:if content(){"selected"}else{""},onclick:move |_|{let open=content();content.set(!open);},if content(){{tr("Close viewport content")}}else{{tr("Edit viewport content")}}}span{class:"form-help",{tr("Layers, sources, crop, CSS and effects belong to this viewport.")}}}}
            }
        // Keep viewport code editors mounted so switching objects keeps drafts.
        div{class:"viewport-content-editor",style:if primary && content(){"display:block"}else{"display:none"},{children}}
    }}
}

#[component]
fn CameraPreview(
    project: Signal<Workspace>,
    scene_id: u32,
    orientation: crate::project::Orientation,
    camera: Camera,
) -> Element {
    let mut fullscreen = use_signal(|| false);
    let mut zoom = use_signal(|| 100u16);
    let diagnostic = use_signal(|| None::<String>);
    rsx! {
        aside {
            class: if fullscreen() {"camera-preview camera-preview-fullscreen"} else {"camera-preview"},
            "aria-label":tr("Active camera preview"),
            onkeydown:move |event| {
                if fullscreen() && event.key() == Key::Named(NamedKey::Escape) {
                    event.prevent_default();
                    event.stop_propagation();
                    fullscreen.set(false);
                }
            },
            div {class:"camera-preview-controls",
                ActionButton {aria_label:tr("Zoom out").to_owned(),disabled:zoom()==100,onclick:move |_|zoom.set(zoom()-25),"−"}
                ActionButton {aria_label:tr("Fit camera image").to_owned(),onclick:move |_|zoom.set(100),
                    if zoom()==100 {{tr("Fit")}} else {"{zoom()}%"}
                }
                ActionButton {aria_label:tr("Zoom in").to_owned(),disabled:zoom()==300,onclick:move |_|zoom.set(zoom()+25),"+"}
                ActionButton {onclick:move |_|fullscreen.set(!fullscreen()),
                    if fullscreen() {{tr("Exit fullscreen")}} else {{tr("Fullscreen")}}
                }
            }
            div {class:"camera-preview-frame",
                crate::scene_preview::ScenePreview {
                    project,scene_id,orientation,diagnostic,placeholders:true,
                    camera_preview:Some(crate::scene_preview::CameraPreviewView {camera,zoom:zoom()})
                }
                if let Some(error)=diagnostic.read().as_ref(){pre {class:"stage-error",role:"alert",{tr_text(error)}}}
            }
        }
    }
}

#[component]
fn CameraInspector(
    project: Signal<Workspace>,
    scene_id: u32,
    camera: Camera,
    canvas_height: f32,
    history: Signal<SceneHistory>,
) -> Element {
    rsx! {div{class:"inspector-body",
        div{class:"inspector-transform",
            VectorInput{label:tr("Position"),value:camera.transform.position,change:move|value|edit_spatial(project,scene_id,history,|s|s.camera.transform.position=value)}
            VectorInput{label:tr("Rotation (degrees)"),value:camera.transform.rotation,change:move|value|edit_spatial(project,scene_id,history,|s|s.camera.transform.rotation=value)}
            div{class:"camera-lens",
                crate::live::Choice{label:tr("Projection"),value:if matches!(camera.projection,Projection::Perspective{..}){"Perspective".to_owned()}else{"Orthographic".to_owned()},choices:vec!["Orthographic".into(),"Perspective".into()],localize_options:true,change:move|v:String|edit_spatial(project,scene_id,history,|s|s.camera.projection=if v=="Perspective"{Projection::Perspective{fov_degrees:60.}}else{Projection::Orthographic{height:canvas_height}})}
                match camera.projection {Projection::Orthographic{height}=>rsx!{FloatInput{label:tr("View height"),value:height,change:move|value:f32|edit_spatial(project,scene_id,history,|s|s.camera.projection=Projection::Orthographic{height:value.clamp(0.01,100_000.)})}},Projection::Perspective{fov_degrees}=>rsx!{FloatInput{label:tr("Field of view"),value:fov_degrees,change:move|value:f32|edit_spatial(project,scene_id,history,|s|s.camera.projection=Projection::Perspective{fov_degrees:value.clamp(1.,175.)})}}}
            }
        }
    }}
}
#[component]
fn ObjectInspector(
    project: Signal<Workspace>,
    scene_id: u32,
    object: SceneObject,
    history: Signal<SceneHistory>,
) -> Element {
    let id = object.id;
    rsx! {div{class:"inspector-body",
        div{class:"inspector-identity",crate::live::CommittedName{label:tr("Name"),value:object.name.clone(),max_bytes:Some(200),change:move|name|edit_inspected_object(project,scene_id,id,history,|o|o.name=name)}
            button{class:if object.visible{"selected"}else{""},onclick:move |_|edit_inspected_object(project,scene_id,id,history,|o|o.visible= !o.visible),if object.visible{{tr("Visible")}}else{{tr("Hidden")}}}
            button{class:"remove-object",onclick:move |_|edit_spatial(project,scene_id,history,|s|s.objects.retain(|o|o.id!=id)),{tr("Remove object")}}
        }
        div{class:"inspector-transform",
            VectorInput{label:tr("Position"),value:object.transform.position,change:move|v|edit_inspected_object(project,scene_id,id,history,|o|o.transform.position=v)}
            VectorInput{label:tr("Rotation (degrees)"),value:object.transform.rotation,change:move|v|edit_inspected_object(project,scene_id,id,history,|o|o.transform.rotation=v)}
            VectorInput{label:tr("Scale / dimensions"),value:object.transform.scale,change:move|v:[f32;3]|edit_inspected_object(project,scene_id,id,history,|o|o.transform.scale=v.map(|n|n.clamp(0.01,100_000.)))}
        }
        match &object.kind {
            ObjectKind::Viewport{primary:true,..}=>rsx!{},
            ObjectKind::Viewport{canvas,..}=>rsx!{
                div{class:"form-grid",
                    crate::live::NumberField{label:tr("Viewport canvas width"),value:canvas.width,min:16,max:(3840*2160/canvas.height.max(1)).min(7680),step:2,change:move|v|edit_inspected_object(project,scene_id,id,history,|o|if let ObjectKind::Viewport{canvas,..}=&mut o.kind{canvas.width=v;})}
                    crate::live::NumberField{label:tr("Viewport canvas height"),value:canvas.height,min:16,max:(3840*2160/canvas.width.max(1)).min(7680),step:2,change:move|v|edit_inspected_object(project,scene_id,id,history,|o|if let ObjectKind::Viewport{canvas,..}=&mut o.kind{canvas.height=v;})}
                }
                ViewportLayers{project,scene_id,object_id:id,history}
            },
            ObjectKind::Plane{color}|ObjectKind::Cube{color}=>rsx!{div{class:"material-properties",VectorInput{label:tr("Color RGB"),value:[color[0],color[1],color[2]],change:move|v:[f32;3]|edit_inspected_object(project,scene_id,id,history,|o|match &mut o.kind{ObjectKind::Plane{color}|ObjectKind::Cube{color}=>color[..3].copy_from_slice(&v.map(|n|n.clamp(0.,1.))),_=>{}})}}},
        }
    }}
}
fn edit_spatial(
    project: Signal<Workspace>,
    scene: u32,
    mut history: Signal<SceneHistory>,
    change: impl FnOnce(&mut SpatialScene),
) {
    edit_scene(project, scene, |spatial| {
        let before = spatial.clone();
        change(spatial);
        history
            .write()
            .record_spatial(scene, before, spatial.clone());
    });
}

fn edit_inspected_object(
    project: Signal<Workspace>,
    scene: u32,
    id: u64,
    history: Signal<SceneHistory>,
    change: impl FnOnce(&mut SceneObject),
) {
    edit_spatial(project, scene, history, |spatial| {
        if let Some(object) = spatial.objects.iter_mut().find(|object| object.id == id) {
            change(object);
        }
    });
}

pub(crate) fn edit_transform(
    project: Signal<Workspace>,
    scene: u32,
    id: u64,
    expected: &Transform,
    transform: Transform,
) -> bool {
    let matches = |workspace: &Workspace| {
        workspace
            .scenes
            .iter()
            .find(|entry| entry.id == scene)
            .and_then(|scene| scene.spatial.as_ref())
            .and_then(|spatial| crate::spatial_view::selected_transform(spatial, id))
            == Some(expected)
    };
    if !matches(&project.peek()) {
        return false;
    }
    if expected != &transform {
        edit_scene(project, scene, |spatial| {
            if let Some(current) = crate::spatial_view::selected_transform_mut(spatial, id) {
                *current = transform;
            }
        });
    }
    true
}
fn edit_scene(mut project: Signal<Workspace>, id: u32, edit: impl FnOnce(&mut SpatialScene)) {
    if let Some(scene) = project
        .write()
        .scenes
        .iter_mut()
        .find(|s| s.id == id)
        .and_then(|s| s.spatial.as_mut())
    {
        edit(scene);
    }
}
#[component]
fn FloatInput(label: &'static str, value: f32, change: EventHandler<f32>) -> Element {
    let mut draft = use_signal(|| value.to_string());
    let mut shown = use_signal(|| value.to_string());
    let mut applied = use_signal(|| value);
    let mut invalid = use_signal(|| false);
    let mut reset = use_signal(|| 0u64);
    use_effect(use_reactive((&value,), move |(value,)| {
        if *draft.peek() == applied.peek().to_string() {
            draft.set(value.to_string());
            shown.set(value.to_string());
            invalid.set(false);
        }
        applied.set(value);
    }));
    let commit = move || {
        let parsed = draft.peek().trim().parse::<f32>();
        match parsed {
            Ok(number) if number.is_finite() => {
                draft.set(number.to_string());
                shown.set(number.to_string());
                change.call(number);
                invalid.set(false);
            }
            _ => {
                draft.set(value.to_string());
                shown.set(value.to_string());
                invalid.set(true);
                reset += 1;
            }
        }
    };
    rsx! {label{class:"field",span{"{label}"}input{key:"{reset}",r#type:"text",inputmode:"decimal","aria-label":label,value:{let _=shown();draft.peek().clone()},"aria-invalid":invalid().to_string(),oninput:move|e|draft.set(e.value()),onblur:move |_|{let mut commit=commit;commit();},onkeydown:move |e|{
        if e.key()==Key::Named(NamedKey::Enter){e.prevent_default();let mut commit=commit;commit();}
        if e.key()==Key::Named(NamedKey::Escape){draft.set(value.to_string());shown.set(value.to_string());invalid.set(false);reset+=1;}
    }}if invalid(){span{class:"field-error",role:"alert",{tr("Enter a finite number")}}}}}
}
#[component]
fn VectorInput(label: &'static str, value: [f32; 3], change: EventHandler<[f32; 3]>) -> Element {
    rsx! {div{class:"vector-field",span{"{label}"}div{class:"vector-inputs",for (axis,name) in ["X","Y","Z"].into_iter().enumerate(){FloatInput{label:name,value:value[axis],change:move|n|{let mut next=value;next[axis]=n;change.call(next);}}}}}}
}
#[component]
fn ViewportLayers(
    project: Signal<Workspace>,
    scene_id: u32,
    object_id: u64,
    history: Signal<SceneHistory>,
) -> Element {
    let mut selection = use_signal(|| {
        project
            .peek()
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .and_then(|s| s.spatial.as_ref())
            .and_then(|s| s.objects.iter().find(|o| o.id == object_id))
            .and_then(|o| match &o.kind {
                ObjectKind::Viewport { layers, .. } => layers.first().map(|l| l.id),
                _ => None,
            })
    });
    let workspace = project.read();
    let sources = workspace
        .sources
        .iter()
        .filter(|source| !source.kind.is_audio_only())
        .cloned()
        .collect::<Vec<_>>();
    let Some(object) = workspace
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.spatial.as_ref())
        .and_then(|s| s.objects.iter().find(|o| o.id == object_id))
    else {
        return rsx! {};
    };
    let ObjectKind::Viewport { canvas, .. } = &object.kind else {
        return rsx! {};
    };
    rsx! {div{class:"viewport-layers",
        h3{{trf("Content · {0}", &[&object.name])}}
        p{class:"form-help",{trf("Editing this viewport only · {0} × {1} canvas pixels. Object position and scale place the entire viewport in the scene; layer CSS places its content.", &[&canvas.width, &canvas.height])}}
        div{class:"row",for source in sources{button{onclick:move |_|{
            let target = LayerTarget {scene:scene_id,viewport:Some(object_id)};
            if let Some(id)=add_layer(project,target,source.id,history){selection.set(Some(id));}
        },"+ {source.name}"}}}
        crate::layer_editor::LayerEditor{project,scene_id,selection,viewport_id:Some(object_id),history:Some(history)}
    }}
}

fn add_chat_object(
    workspace: &mut Workspace,
    scene_id: u32,
    history: &mut SceneHistory,
) -> Option<u64> {
    let scene = workspace.scenes.iter().find(|s| s.id == scene_id)?;
    let spatial = scene.spatial.as_ref()?;
    let viewports = spatial
        .objects
        .iter()
        .filter(|o| matches!(o.kind, ObjectKind::Viewport { .. }))
        .count();
    if spatial.objects.len() >= 32 || viewports >= 8 || workspace.sources.len() >= 8 {
        return None;
    }
    let source_index = workspace.sources.len();
    workspace.add_source();
    let source = workspace.sources.last_mut()?;
    source.name = "Chat".into();
    source.kind = acheflow_media_api::visual::SourceKind::Chat(Default::default());
    source.url.clear();
    source.key.clear();
    source.resolution = crate::project::Resolution {
        width: 420,
        height: 720,
    };
    let source_id = source.id;
    let source = source.clone();
    let scene = workspace.scenes.iter_mut().find(|s| s.id == scene_id)?;
    let id = crate::project::new_entity_id();
    let spatial = scene.spatial.as_mut()?;
    let object = SceneObject {
        id,
        name: "Chat".into(),
        visible: true,
        transform: Transform {
            position: [0., 0., 100.],
            scale: [420., 720., 1.],
            ..Default::default()
        },
        kind: ObjectKind::Viewport {
            primary: false,
            canvas: crate::project::Resolution {
                width: 420,
                height: 720,
            },
            layers: vec![acheflow_media_api::workspace::Layer {
                source_id,
                width: 420,
                height: 720,
                ..Default::default()
            }],
        },
    };
    history.record_chat_object(
        scene_id,
        source,
        source_index,
        object.clone(),
        spatial.objects.len(),
    );
    spatial.objects.push(object);
    Some(id)
}

#[cfg(test)]
mod chat_object_tests {
    use super::*;
    #[test]
    fn chat_object_has_independent_content_and_roundtrips() {
        let mut workspace = Workspace::default();
        let scene = workspace.add_scene(crate::project::Orientation::Horizontal);
        workspace.migrate_spatial();
        let original = workspace.scenes[0].layers.clone();
        let id = add_chat_object(&mut workspace, scene, &mut SceneHistory::default()).unwrap();
        let object = workspace.scenes[0]
            .spatial
            .as_ref()
            .unwrap()
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap();
        let ObjectKind::Viewport {
            primary,
            canvas,
            layers,
        } = &object.kind
        else {
            panic!("chat viewport missing")
        };
        assert!(!primary);
        assert_eq!(canvas.width, 420);
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].source_id, workspace.sources[0].id);
        assert!(matches!(
            workspace.sources[0].kind,
            acheflow_media_api::visual::SourceKind::Chat(_)
        ));
        assert_eq!(workspace.scenes[0].layers, original);
        workspace.validate().unwrap();
        let restored: Workspace =
            serde_json::from_str(&serde_json::to_string(&workspace).unwrap()).unwrap();
        assert_eq!(restored, workspace);
    }
    #[test]
    fn chat_history_checks_dependencies_and_reused_source_ids() {
        let mut workspace = Workspace::default();
        let scene = workspace.add_scene(crate::project::Orientation::Horizontal);
        let other_scene = workspace.add_scene(crate::project::Orientation::Vertical);
        workspace.migrate_spatial();
        let mut history = SceneHistory::default();
        let _ = add_chat_object(&mut workspace, scene, &mut history).unwrap();
        let source = workspace.sources[0].clone();

        workspace.add_layer(other_scene, source.id);
        let before = workspace.clone();
        assert!(!history.step(&mut workspace, false));
        assert_eq!(workspace, before);
        workspace.scenes[1].layers.clear();

        workspace.sources[0].name.push_str(" changed elsewhere");
        assert!(!history.step(&mut workspace, false));
        workspace.sources[0] = source.clone();
        assert!(history.step(&mut workspace, false));

        workspace.add_source();
        assert_eq!(workspace.sources[0].id, source.id);
        assert!(!history.step(&mut workspace, true));
        workspace.sources.clear();
        assert!(history.step(&mut workspace, true));
        assert_eq!(workspace.sources[0], source);
        workspace.validate().unwrap();
    }

    #[test]
    fn failed_chat_creation_leaves_workspace_unchanged() {
        let mut workspace = Workspace::default();
        let scene = workspace.add_scene(crate::project::Orientation::Horizontal);
        workspace.migrate_spatial();
        for _ in 0..8 {
            workspace.add_source();
        }
        let before = workspace.clone();
        assert!(add_chat_object(&mut workspace, scene, &mut SceneHistory::default()).is_none());
        assert_eq!(workspace, before);
    }
}
