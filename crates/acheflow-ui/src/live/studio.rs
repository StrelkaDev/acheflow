use super::*;

#[component]
pub(super) fn Studio(project: Signal<Workspace>, visible: bool) -> Element {
    let client = use_context::<LiveClient>();
    let status_unknown = client.status_unconfirmed();
    let controls_disabled = client.media_controls_disabled();
    let start_disabled = controls_disabled;
    let can_control_media = crate::server_access::allows(P::MediaManage);
    let can_start_program = crate::server_access::allows_all(&P::WORKSPACE_MANAGEMENT);
    let can_view_program = crate::server_access::section_allowed(&[P::StudioView]);
    let show_scene_selector =
        crate::server_access::section_allowed(&[P::StudioView, P::ScenesManage]);
    let show_mixer = crate::server_access::workspace_editor_visible();
    // A start and a stop can arrive in one Dioxus mutation batch. Blitz
    // resolves form owners at the end of that batch, so mounting and then
    // dropping the program controls in it would leave dangling button IDs.
    // Commit only the settled status to the layout. Commands still use the
    // live client and never write to this presentation snapshot.
    let mut displayed = use_signal(|| client.status.peek().clone());
    use_effect(move || {
        let latest = client.status.read();
        if *displayed.peek() != *latest {
            displayed.set(latest.clone());
        }
    });
    let snapshot = displayed.read();
    let status = snapshot.as_ref().filter(|s| {
        let workspace = project.read();
        s.workspace_id.as_deref() == Some(&workspace.id)
            && s.project_id.as_ref() == Some(&workspace.project_id)
    });
    let preview_selection = [use_signal(|| None), use_signal(|| None)];
    let initial_scenes: [Option<u32>; 2] = std::array::from_fn(|index| {
        let orientation = Orientation::ALL[index];
        let workspace = project.read();
        studio_scene(
            &workspace,
            orientation,
            preview_selection[index](),
            workspace.active(orientation),
        )
    });
    let sync = try_consume_context::<crate::workspace_sync::WorkspaceSync>();
    let saved_streams =
        Orientation::ALL.map(|orientation| sync.and_then(|sync| sync.saved_stream(orientation)));
    let owned = status.is_some();
    let start_scenes = std::array::from_fn(|index| {
        initial_scenes[index].filter(|scene| {
            !owned || sync.is_some_and(|sync| sync.can_take_scene(Orientation::ALL[index], *scene))
        })
    });
    let can_start_selected =
        start_scenes == initial_scenes && start_scenes.iter().any(Option::is_some);
    let running = status.is_some_and(|s| !s.formats.is_empty());
    let formats = Orientation::ALL.map(|orientation| {
        status.and_then(|status| {
            status
                .formats
                .iter()
                .find(|format| format.orientation == orientation)
        })
    });
    let outputs = || {
        status
            .into_iter()
            .flat_map(|status| &status.formats)
            .flat_map(|format| &format.outputs)
    };
    let publishing = outputs().any(|output| output_is_active(output.state));
    let mut restart_confirmation = use_signal(|| None::<Vec<RestartDestination>>);
    let restart_destinations = publishing.then(|| restart_destinations(status));
    let can_start_all = if running {
        outputs().any(|output| !output_is_active(output.state))
    } else {
        let workspace = project.read();
        can_start_selected
            && Orientation::ALL
                .into_iter()
                .enumerate()
                .any(|(index, orientation)| {
                    start_scenes[index].is_some()
                        && saved_streams[index]
                            .as_ref()
                            .unwrap_or_else(|| workspace.stream(orientation))
                            .outputs
                            .iter()
                            .any(|output| output.enabled)
                })
    };
    rsx! {
        if can_start_program && running {
            nav {class:"studio-take-bar", "aria-label":tr("Scene switching"),
                for (index, orientation) in Orientation::ALL.into_iter().enumerate() {
                    if let Some(format)=formats[index] {
                        StudioTakeRow {key:"{orientation.label()}",project, orientation,
                            selection:preview_selection[index], program:format.applied_scene.clone(), status_unknown,
                            publishing:format.outputs.iter().any(|out|output_is_active(out.state))}
                    }
                }
            }
        }
        div {class:"studio-scroll",
        div {class:"live-content",
        div {class:"page-heading",div {h1 {{tr("Studio")}}p {{tr("Compose and publish both formats to your configured destinations.")}}}
            div {class:"row",
                if running && can_control_media {
                    button {class:"stop-button",disabled:controls_disabled,onclick:move |_|client.command(Action::Stop),if publishing {{tr("Stop live")}}else{{tr("Stop program preview")}}}
                } else if !running && can_start_program {
                    button {disabled:start_disabled || !can_start_selected,onclick:move |_|client.command(Action::Start {output:None,preview_only:true,scenes:start_scenes}),{tr("Start program preview")}}
                }
                if (running && can_control_media) || (!running && can_start_program) {
                    button {class:"primary",disabled:start_disabled || !can_start_all,
                    onclick:move |_|client.command(if running {Action::Outputs(OutputAction::Start,None)} else {Action::Start {output:None,preview_only:false,scenes:start_scenes}}),
                    {tr("Start all outputs")}
                    }
                }
                if can_control_media && let Some(destinations)=restart_destinations.as_ref() {
                    ActionButton {id:"review-restart-outputs",disabled:controls_disabled,expanded:Some(restart_confirmation.read().is_some()),onclick:{
                        let destinations=destinations.clone();
                        move |_|restart_confirmation.set(Some(destinations.clone()))
                    },{tr("Restart all outputs")}}
                }
            }
        }
        if can_control_media && let Some(destinations)=restart_confirmation.read().clone() {
            RestartOutputsConfirmation {destinations, disabled:controls_disabled,
                confirmation:restart_confirmation, current:restart_destinations.clone()}
        }
        if running {crate::video_preview::PreviewRate {compact:true}}
        if visible {ServerLoadPanel {}}
        if can_start_program {
            p {class:"studio-help form-help",{tr("Use Start program preview to run the server composition. Start an output to go live.")}}
        }
        if visible {crate::source_settings::StudioSourcePreview {project}}
        div {class:"studio-grid",for (index,o) in Orientation::ALL.into_iter().enumerate() {
            section {key:"{o.label()}-{project.read().id}-{project.read().server_url}",class:"panel",div {class:"panel-heading studio-format-heading",h2 {{tr(o.label())}}
                span {class:"badge studio-format-status",role:"status",
                    "data-attention":(!status_unknown && formats[index].is_some_and(|format| format.outputs.iter().any(|out| OutputPhase::of(out).needs_attention()))).to_string(),
                    if status_unknown {{tr("Status unconfirmed")}}else if let Some(format)=formats[index] {
                    {output_summary(&format.outputs)}
                }else{{tr("Offline")}}}
                if can_control_media && formats[index].is_some() {
                    button {class:"stop-button",disabled:controls_disabled,onclick:move |_|client.command(Action::StopFormat(o)),{tr("Stop format")}}
                }
            }
                if let Some(format)=formats[index] {
                    div {class:"studio-preview-pair",
                    if show_scene_selector {StudioSceneSelector {
                        project, orientation:o, visible, running:true, selection:preview_selection[index],
                        publishing:format.outputs.iter().any(|out|output_is_active(out.state)),
                        program:format.applied_scene.as_ref().map(|scene|scene.id),
                    }}
                    div {class:"studio-program",
                    if let Some(scene)=&format.applied_scene {
                        div {class:"panel-heading",
                            h3 {if status_unknown {{tr("Last confirmed program")}}else if format.outputs.iter().any(|out|out.state==OutputState::Streaming) {{tr("On air")}}else{{tr("Program preview")}}}
                            span {"{scene.name}"}
                        }
                    }
                    if can_view_program {StudioPreview {orientation:o,base:saved_streams[index].as_ref().map_or_else(|| project.read().stream(o).base.clone(), |stream| stream.base.clone()),profiles:format.preview_profiles.clone(),render_fps:format.render_load.target_fps,visible}}
                    div {class:"panel-note",SceneInputStatus {project,orientation:o}
                        if let Some(renderer)=format.renderer.as_ref(){p {{trf("Renderer: {0}", &[&renderer])}}}
                        if let Some(error)=format.error.as_ref(){p {class:"field-error",role:"alert",{tr_text(error)}}}
                        span {{trf("Rendered frames: {0} · audio is mixed into the outputs", &[&format.frames])}}
                        if visible && format.render_load.target_fps > 0 {
                            StudioRenderTelemetry {orientation:o,time_seconds:format.time_seconds,load:format.render_load.clone()}
                        }
                    }

                    for out in &format.outputs {
                        div {key:"{out.index}",class:"output-status",strong {"{out.name}"}span {class:"badge","{out.protocol.label()}"}span {class:"badge studio-output-state",role:"status",
                            if status_unknown {{tr("Last reported: ")}}
                            {tr(OutputPhase::of(out).label())}
                            if out.state==OutputState::Starting && let Some(attempt)=out.reconnect_attempt {{trf(" · attempt {0}", &[&attempt])}}
                        }span {{trf("{0} frames · {1} kbps", &[&out.frames, &format_args!("{:.0}", out.bitrate_kbps)])}}
                            if can_control_media {
                                ActionButton {disabled:controls_disabled,onclick:{
                                let target=OutputTarget {orientation:o,index:out.index};
                                let action=if output_is_active(out.state) {OutputAction::Restart} else {OutputAction::Start};
                                move |_|client.command(Action::Outputs(action,Some(target)))
                                },if output_is_active(out.state) {{tr("Restart output")}} else {{tr("Start output")}}}
                                if status.is_some_and(|status| status.stop_output_supported) && output_is_active(out.state) {
                                    ActionButton {class:"stop-button studio-stop-output",disabled:controls_disabled,aria_label:Some(trf("Stop output {0}", &[&out.name])),
                                        onclick:{let target=OutputTarget {orientation:o,index:out.index};move |_|client.command(Action::Outputs(OutputAction::Stop,Some(target)))},
                                        {tr("Stop output")}}
                                }
                            }
                            if let Some(fps)=out.encoding_fps {span {"FFmpeg {fps:.1} FPS"}}
                            if let Some(speed)=out.realtime_speed {span {{trf("{0}× real time", &[&format_args!("{:.2}", speed)])}}}
                            if let Some(timing)=out.track_timing.as_ref() {
                                for (name,track) in [(tr("Video"),timing.video.as_ref()),(tr("Audio"),timing.audio.as_ref())] {
                                    if let Some(track)=track {
                                        span {key:"{name}-timing",{trf("{0} FFmpeg p95 {1} ms", &[&name, &format_args!("{:.2}", track.pipeline_p95_ms)])}
                                            if let Some(encode)=track.encode_p95_ms {{trf(" · encode stage {0} ms", &[&format_args!("{:.2}", encode)])}}
                                        }
                                    }
                                }
                            }
                            if out.restart_required {span {class:"badge",{tr("Saved profile · restart to apply")}}}
                            if let Some(encoder)=out.encoder.as_ref(){span {"{encoder} · ",if out.hardware {{tr("Hardware")}}else{{tr("Software")}}}}
                            if let Some(bus)=out.audio_bus {span {{trf("Audio: scene {0} → bus {1}", &[&out.audio_scene.unwrap_or(0), &bus])}}if visible {crate::audio_mixer::LiveMeters {target:MeterTarget::Output {orientation:o,index:out.index},fallback:out.audio_meter.clone()}}}
                            if out.repeated_video_frames > 0 || out.inserted_audio_blocks > 0 || out.reconnects > 0 {
                                span {{trf("{0} repeated frames · {1} silence blocks · {2} reconnects", &[&out.repeated_video_frames, &out.inserted_audio_blocks, &out.reconnects])}}
                            }
                            if let Some(error)=out.error.as_ref(){p {class:"field-error",{tr_text(error)}}}
                        }
                    }
                    if show_mixer {crate::studio_mixer::StudioMixer {project,orientation:o,visible,preview_scene:Some(initial_scenes[index])}}
                    }
                    }
                }else {
                    if show_scene_selector {StudioSceneSelector {project,orientation:o,visible,selection:preview_selection[index]}}
                    if can_start_program && let Some(scene_id) = start_scenes[index] {
                        {
                            let scenes = std::array::from_fn(|i| (i == index).then_some(scene_id));
                            let destinations = {
                                let workspace = project.read();
                                saved_streams[index].as_ref().unwrap_or_else(|| workspace.stream(o))
                                    .outputs.iter().enumerate().filter(|(_, output)| output.enabled)
                                    .map(|(index, output)| (index, output.name.clone())).collect::<Vec<_>>()
                            };
                            rsx! {
                                button {disabled:start_disabled,onclick:move |_|client.command(Action::Start {output:None,preview_only:true,scenes}),{tr("Start format preview")}}
                                for (output_index,name) in destinations {
                                    div {key:"{output_index}",class:"output-status",strong {"{name}"}
                                        button {disabled:start_disabled,onclick:move |_|client.command(Action::Start {output:Some(OutputTarget {orientation:o,index:output_index}),preview_only:false,scenes}),{tr("Start output")}}
                                    }
                                }
                            }
                        }
                    } else if can_start_program && initial_scenes[index].is_some() {
                        p {class:"form-help",{tr("Save the selected scene to start its program preview or outputs.")}}
                    }
                    if show_mixer {crate::studio_mixer::StudioMixer {project,orientation:o,visible,preview_scene:Some(initial_scenes[index])}}
                }
            }
        }}
        }}
    }
}

#[derive(Clone, PartialEq)]
struct RestartDestination {
    orientation: Orientation,
    index: usize,
    name: String,
    active: bool,
}

fn restart_destinations(status: Option<&LiveStatus>) -> Vec<RestartDestination> {
    status
        .into_iter()
        .flat_map(|status| &status.formats)
        .flat_map(|format| {
            format.outputs.iter().map(|out| RestartDestination {
                orientation: format.orientation,
                index: out.index,
                name: out.name.clone(),
                active: output_is_active(out.state),
            })
        })
        .collect()
}

#[component]
fn RestartOutputsConfirmation(
    destinations: Vec<RestartDestination>,
    current: Option<Vec<RestartDestination>>,
    mut confirmation: Signal<Option<Vec<RestartDestination>>>,
    disabled: bool,
) -> Element {
    let client = use_context::<LiveClient>();
    let changed = current
        .as_ref()
        .is_some_and(|current| *current != destinations);
    rsx! {
        section {class:"panel padded studio-restart-confirmation","aria-labelledby":"restart-outputs-heading",
            onkeydown:move|event| if event.key()==Key::Named(NamedKey::Escape) {confirmation.set(None);},
            h3 {id:"restart-outputs-heading",{tr("Restart these outputs?")}}
            p {{tr("Restarting interrupts transmission on the listed outputs.")}}
            ul {
                for destination in &destinations {
                    li {key:"{destination.orientation.label()}-{destination.index}",
                        {tr(destination.orientation.label())}" · {destination.name}"
                        if !destination.active {{tr(" · will start")}}
                    }
                }
            }
            if changed {p {role:"status",{tr("Output status changed. Review the updated list before restarting.")}}}
            div {class:"row",
                ActionButton {id:"cancel-restart-outputs",onclick:move |_|confirmation.set(None),{tr("Cancel")}}
                ActionButton {id:"confirm-restart-outputs",class:"primary",disabled:disabled || current.is_none(),onclick:move |_| {
                    if client.media_controls_disabled() || !client.owns() {
                        return;
                    }
                    let latest = restart_destinations(client.status.peek().as_ref());
                    if !latest.iter().any(|out| out.active) {
                        confirmation.set(None);
                        return;
                    }
                    if latest != destinations {
                        confirmation.set(Some(latest));
                        return;
                    }
                    confirmation.set(None);
                    client.command(Action::Outputs(OutputAction::Restart,None));
                },if changed {{tr("Review updated outputs")}}else{{tr("Restart listed outputs")}}}
            }
        }
    }
}

#[component]
pub(super) fn DraftPreviewInputs(project: Signal<Workspace>, scene_id: u32) -> Element {
    use crate::source_settings::{
        KeepSourcePreview, can_activate_preview, preview_source_registered,
    };
    let client = use_context::<LiveClient>();
    let mut open = use_signal(|| false);
    let can_request = client.owns()
        && can_activate_preview(true)
        && client
            .status
            .read()
            .as_ref()
            .is_some_and(|status| !status.activated);
    use_effect(use_reactive((&can_request,), move |(allowed,)| {
        if !allowed && open() {
            open.set(false);
        }
    }));
    if !can_request {
        return rsx! {};
    }
    let workspace = project.read();
    let Some(scene) = workspace.scenes.iter().find(|scene| scene.id == scene_id) else {
        return rsx! {};
    };
    let ids = crate::scene_preview::draft_capture_sources(&workspace, scene);
    let (available, missing): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .partition(|id| preview_source_registered(*id));
    let status = client.status.read();
    let previewing = open();
    rsx! {
        if previewing || !available.is_empty() {
            div {class:"row padded draft-preview-controls",
                button {"aria-pressed":previewing.to_string(),onclick:move |_|open.set(!open()),
                    if previewing {{tr("Stop draft capture")}} else {{tr("Preview draft inputs")}}
                }
            }
        }
        if !missing.is_empty() {
            p {class:"form-help padded",{tr("Add the draft’s remaining sources to the server to preview them.")}}
        }
        if previewing {
            for id in available {
                {
                    let input = status.as_ref().and_then(|status|status.sources.iter().find(|source|source.id==id));
                    let name = workspace.sources.iter().find(|source|source.id==id).map(|source|source.name.clone());
                    rsx! {
                        KeepSourcePreview {key:"{id}",source_id:id,name,
                            waiting:input.is_none_or(|input|!input.connected && input.error.is_none()),
                            capture_error:input.and_then(|input|input.error.clone())}
                    }
                }
            }
        }
    }
}

fn studio_scene(
    workspace: &Workspace,
    orientation: Orientation,
    selection: Option<Option<u32>>,
    fallback: Option<u32>,
) -> Option<u32> {
    match selection {
        Some(None) => None,
        Some(Some(id))
            if workspace
                .scenes
                .iter()
                .any(|scene| scene.id == id && scene.orientation == orientation) =>
        {
            Some(id)
        }
        _ => fallback,
    }
}

#[component]
fn StudioTakeRow(
    project: Signal<Workspace>,
    orientation: Orientation,
    selection: Signal<Option<Option<u32>>>,
    program: Option<acheflow_media_api::live::AppliedScene>,
    status_unknown: bool,
    publishing: bool,
) -> Element {
    let workspace = project.read();
    let program_id = program.as_ref().map(|scene| scene.id);
    let next = studio_scene(&workspace, orientation, selection(), program_id)
        .filter(|scene| Some(*scene) != program_id)
        .and_then(|id| workspace.scenes.iter().find(|scene| scene.id == id));
    let current_name = program.as_ref().map_or("—", |scene| scene.name.as_str());
    let next_name = next.map_or("—", |scene| scene.name.as_str());
    let scene_id = next.map(|scene| scene.id);
    let sync = try_consume_context::<crate::workspace_sync::WorkspaceSync>();
    let can_take =
        scene_id.is_some_and(|id| sync.is_some_and(|sync| sync.can_take_scene(orientation, id)));
    rsx! {
        div {class:"studio-take-row", "aria-label":tr(orientation.label()),
            div {class:"studio-take-scenes",
                strong {{tr(orientation.label())}}
                span {title:current_name,if status_unknown {{tr("Last confirmed: ")}}else{{tr("Program: ")}}"{current_name}"}
                span {title:next_name,{trf("Next: {0}", &[&next_name])}}
            }
            SceneTakeButton {orientation, scene_id, can_take, publishing, class:"studio-mobile-take"}
        }
    }
}

#[component]
fn SceneTakeButton(
    orientation: Orientation,
    scene_id: Option<u32>,
    can_take: bool,
    publishing: bool,
    class: String,
) -> Element {
    let client = use_context::<LiveClient>();
    let label = if publishing { "Take live" } else { "Use scene" };
    rsx! {
        ActionButton {class:format!("primary {class}"), disabled:!can_take || client.media_controls_disabled() || (client.scoped_pending)(),
            aria_label:Some(format!("{} · {}", tr(label), tr(orientation.label()))),
            onclick:move |_| if let Some(scene_id)=scene_id { client.take_scene(orientation,scene_id); },
            {tr(label)}
        }
    }
}

#[component]
pub(super) fn StudioSceneSelector(
    project: Signal<Workspace>,
    orientation: Orientation,
    visible: bool,
    mut selection: Signal<Option<Option<u32>>>,
    #[props(default)] running: bool,
    #[props(default)] publishing: bool,
    #[props(default)] program: Option<u32>,
) -> Element {
    let client = use_context::<LiveClient>();
    let sync = try_consume_context::<crate::workspace_sync::WorkspaceSync>();
    let mut editing = use_signal(|| None::<u32>);
    let workspace = project.read();
    let scenes: Vec<_> = workspace
        .scenes
        .iter()
        .filter(|scene| scene.orientation == orientation)
        .map(|scene| (scene.id, scene.name.clone()))
        .collect();
    let current = if running {
        studio_scene(&workspace, orientation, selection(), program).or(program)
    } else {
        studio_scene(
            &workspace,
            orientation,
            selection(),
            workspace.active(orientation),
        )
    };
    let changed = current
        .and_then(|scene| sync?.scene_save_state(scene))
        .is_some_and(|state| state.changed);
    let can_edit = crate::server_access::section_allowed(&[P::ScenesManage])
        && (!client.owns() || crate::server_access::allows(P::ScenesManage));
    let can_manage_program = crate::server_access::allows_all(&P::WORKSPACE_MANAGEMENT);
    let editing_current = can_edit && current.is_some() && editing() == current;
    let draft = current.filter(|id| !running || Some(*id) != program || changed || editing_current);
    let switching = draft.is_some_and(|id| Some(id) != program);
    let can_take = switching
        && draft
            .is_some_and(|scene| sync.is_some_and(|sync| sync.can_take_scene(orientation, scene)));
    rsx! {
        div {class:"studio-draft",
        div {class:"padded field",
            span {{tr("Draft scene")}}
            div {class:"row",
                if !running {
                    ActionButton {class:if current.is_none(){"selected"}else{""},pressed:Some(current.is_none()),onclick:move |_|selection.set(Some(None)),{tr("No scene")}}
                }
                for (id,name) in scenes {
                    ActionButton {key:"{id}",class:if current==Some(id){"selected"}else{""},
                        pressed:Some(current==Some(id)),onclick:move |_|{
                            if editing.peek().is_some() {editing.set(Some(id));}
                            selection.set(Some(Some(id)));
                        },"{name}"
                    }
                }
                if can_edit && let Some(scene_id)=current {
                    ActionButton {class:"studio-edit-draft",expanded:Some(editing_current),onclick:move |_| {
                        editing.set((!editing_current).then_some(scene_id));
                    },if editing_current {{tr("Close inspector")}} else {{tr("Edit draft")}}}
                }
            }
        }
        if let Some(scene_id)=draft {
            div {class:"studio-draft-preview",
                if running || changed {
                    div {class:"panel-heading",
                        h3 {{tr("Draft preview")}}
                        div {class:"row",
                            if changed {SaveSceneButton {scene_id}}
                            if switching && can_manage_program {
                                SceneTakeButton {orientation,scene_id:Some(scene_id),can_take,publishing,
                                    class:if running {"studio-desktop-take"}else{""}}
                            }
                        }
                    }
                }
                if switching && can_manage_program && !can_take {
                    p {class:"padded form-help",{tr("Save this scene and its sources before taking it live.")}}
                }
                if !running && visible {DraftPreviewInputs {project,scene_id}}
                StudioDraftCanvas {key:"{scene_id}",project,scene_id,orientation,visible,editing:editing_current}
            }
        } else if !running {
            Canvas {project,scene_id:None,orientation,live_images:false}
        }
        }
    }
}

#[component]
fn StudioDraftCanvas(
    project: Signal<Workspace>,
    scene_id: u32,
    orientation: Orientation,
    visible: bool,
    editing: bool,
) -> Element {
    let mut selection = use_signal(|| None::<u64>);
    let history = use_scene_histories(project).get(&project.peek(), scene_id);
    let target = crate::layer_editor::LayerTarget {
        scene: scene_id,
        viewport: None,
    };
    rsx! {
        if editing {
            div {class:"panel-heading",h3 {{tr("Primary viewport")}}}
        }
        Canvas {project,scene_id:Some(scene_id),orientation,editable:editing,live_images:visible,
            selection:editing.then_some(selection),history:editing.then_some(history)}
        if editing {
            div {class:"studio-draft-inspector",
                div {class:"panel-heading",h3 {{tr("Draft inspector")}}
                    div {class:"row",crate::scene_canvas::HistoryControls {project,history}}
                }
                div {class:"row padded",for source in project.read().sources.iter().filter(|source|!source.kind.is_audio_only()) {
                    ActionButton {key:"{source.id}",onclick:{
                        let source_id=source.id;
                        move |_| if let Some(layer)=crate::layer_editor::add_layer(project,target,source_id,history) {selection.set(Some(layer));}
                    },"+ {source.name}"}
                }}
                LayerEditor {project,scene_id,selection,history:Some(history)}
            }
        }
    }
}

pub(super) fn scene_on_air(client: LiveClient, scene_id: u32) -> Option<bool> {
    if !client.owns() {
        return None;
    }
    let status = client.status.read();
    let format = status.as_ref()?.formats.iter().find(|format| {
        format
            .applied_scene
            .as_ref()
            .is_some_and(|scene| scene.id == scene_id)
    })?;
    Some(
        !client.status_unconfirmed()
            && format
                .outputs
                .iter()
                .any(|output| output.state == OutputState::Streaming),
    )
}

#[component]
pub(super) fn SaveSceneButton(scene_id: u32) -> Element {
    let client = use_context::<LiveClient>();
    let save_state = try_consume_context::<crate::workspace_sync::WorkspaceSync>()
        .and_then(|sync| sync.scene_save_state(scene_id));
    let Some(state) = save_state.filter(|_| client.owns()) else {
        return rsx! {span {class:"form-help",{tr("Local draft")}}};
    };
    if !crate::server_access::allows_all(&P::WORKSPACE_MANAGEMENT) {
        return rsx! {};
    }
    let label = match scene_on_air(client, scene_id) {
        Some(true) => "Update on air",
        Some(false) => "Update program",
        None if state.saved => "Save scene",
        None => "Add scene to server",
    };
    rsx! {
        if !state.available {
            span {class:"form-help",{tr("Save the scene’s sources and format settings first.")}}
        }
        ActionButton {
            disabled:!state.available || (client.busy)() || (client.scoped_pending)(),
            onclick:move |_|client.save_scene(scene_id),{tr(label)}
        }
    }
}

fn output_is_active(state: OutputState) -> bool {
    matches!(state, OutputState::Starting | OutputState::Streaming)
}

#[derive(Clone, Copy)]
enum OutputPhase {
    OnAir,
    Starting,
    Reconnecting,
    Failed,
    Stopped,
}

impl OutputPhase {
    const ALL: [Self; 5] = [
        Self::OnAir,
        Self::Starting,
        Self::Reconnecting,
        Self::Failed,
        Self::Stopped,
    ];

    fn of(output: &OutputStatus) -> Self {
        match output.state {
            OutputState::Streaming => Self::OnAir,
            OutputState::Starting if output.reconnect_attempt.is_some() => Self::Reconnecting,
            OutputState::Starting => Self::Starting,
            OutputState::Failed => Self::Failed,
            OutputState::Stopped => Self::Stopped,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::OnAir => "On air",
            Self::Starting => "Starting",
            Self::Reconnecting => "Reconnecting",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    fn needs_attention(self) -> bool {
        matches!(self, Self::Reconnecting | Self::Failed)
    }
}

fn output_summary(outputs: &[OutputStatus]) -> String {
    if outputs.is_empty() {
        return tr("Preview only").into();
    }
    let mut counts = [0; OutputPhase::ALL.len()];
    for output in outputs {
        counts[OutputPhase::of(output) as usize] += 1;
    }
    OutputPhase::ALL
        .into_iter()
        .filter_map(|phase| {
            let count = counts[phase as usize];
            (count > 0).then(|| trf("{0} {1}", &[&count, &tr(phase.label()).to_lowercase()]))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[component]
fn StudioPreview(
    orientation: Orientation,
    base: Resolution,
    profiles: Vec<acheflow_media_api::live::OutputPreviewProfile>,
    render_fps: u32,
    visible: bool,
) -> Element {
    let client = use_context::<LiveClient>();
    let mut selected = use_signal(|| None::<usize>);
    let mut encoded = use_signal(|| false);
    let active = profiles
        .iter()
        .find(|profile| Some(profile.index) == selected());
    let size = active.map_or(&base, |profile| &profile.resolution);
    let show_encoded = active.is_some() && encoded();
    let mode_query = if show_encoded {
        "&mode=encoded"
    } else {
        "&mode=lossless"
    };
    let url = client.preview(&format!(
        "/api/live/preview/{}.jpg",
        orientation.label().to_lowercase()
    ));
    let url = active.map_or_else(
        || format!("{url}{mode_query}"),
        |profile| format!("{url}&output={}{mode_query}", profile.index),
    );
    let mut options = vec![(String::new(), tr("Scene canvas").to_owned())];
    options.extend(profiles.iter().map(|profile| {
        (
            profile.index.to_string(),
            format!("{} · {}", profile.index + 1, profile.name),
        )
    }));
    rsx! {
        if visible { crate::platform_preview::PreviewSource {
        options, local_value:active.map(|profile|profile.index.to_string()).unwrap_or_default(),
        onlocal:move |key:String| selected.set(key.parse().ok()),
        if let Some(profile)=active {
            div {class:"padded",
                    p {class:"form-help",
                        {trf("{0} · {1} × {2} · {3} FPS · {4} · {5} {6} kbps", &[&profile.protocol.label(), &profile.resolution.width, &profile.resolution.height, &profile.fps, &profile.codec, &profile.bitrate_mode.label(), &profile.bitrate_kbps.saturating_add(profile.audio_bitrate_kbps)])}
                    }
                    div {class:"row",
                        button {class:if show_encoded {"selected"}else{""},"aria-pressed":show_encoded.to_string(),onclick:move |_| {
                            if !encoded() {
                                encoded.set(true);
                            }
                        },{tr("After encoding")}}
                        button {class:if show_encoded {""}else{"selected"},"aria-pressed":(!show_encoded).to_string(),onclick:move |_|encoded.set(false),{tr("Before encoding")}}
                    }
                    if show_encoded {
                        p {class:"form-help",{trf("Local video encode · snapshots up to {0} FPS", &[&acheflow_media_api::live::ENCODED_PREVIEW_SNAPSHOT_FPS])}}
                    } else if u64::from(profile.resolution.width) * u64::from(profile.resolution.height) > 3840 * 2160 {
                        p {class:"form-help",{tr("The preview is scaled down to fit the 4K pixel budget.")}}
                    }
            }
        }
        div {class:"canvas-wrap",div {
            class:if orientation==Orientation::Vertical{"live-preview-frame portrait"}else{"live-preview-frame"},
            style:format!("aspect-ratio: {} / {};",size.width,size.height),
            VideoPreview {url,max_fps:Some(render_fps),encoded:show_encoded}
        }}
        }}
    }
}

#[cfg(test)]
mod studio_selection_tests {
    use super::*;
    use blitz_dom::{Document, DocumentConfig};
    use blitz_traits::{
        events::{
            BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords,
            UiEvent,
        },
        shell::Viewport,
    };
    use dioxus_native::DioxusDocument;
    use std::{cell::Cell, rc::Rc};

    struct Harness {
        workspace: Workspace,
        project: Cell<Option<Signal<Workspace>>>,
    }

    struct StatusHarness {
        workspace: Workspace,
        client: Cell<Option<LiveClient>>,
        session: Cell<Option<Signal<Option<acheflow_media_api::access::Session>>>>,
    }

    fn status_app() -> Element {
        let harness = consume_context::<Rc<StatusHarness>>();
        let project = use_signal(|| harness.workspace.clone());
        let session = use_signal(|| {
            use acheflow_media_api::access::{Device, Session, User};
            Some(Session {
                project_id: Default::default(),
                user: User {
                    id: "operator".into(),
                    name: "Operator".into(),
                },
                server_id: "server".into(),
                device: Device {
                    id: "device".into(),
                    user_id: "operator".into(),
                    name: "Device".into(),
                    expires_at_ms: u64::MAX,
                    permissions: P::ALL.into(),
                },
            })
        });
        let access = crate::server_access::AccessState {
            session,
            error: use_signal(String::new),
        };
        use_context_provider(|| access);
        harness.session.set(Some(session));
        harness
            .client
            .set(Some(crate::live_client::use_live_client(project)));
        let histories = use_scene_histories(project);
        use_context_provider(|| histories);
        rsx! {
            style {{include_str!("../dashboard.css")}}
            div {style:"position:relative; height:100vh",
                div {class:"tab-scroll active",
                    div {class:"studio-tab-content",Studio {project, visible:false}}
                }
            }
        }
    }

    #[tokio::test]
    async fn studio_distinguishes_on_air_outputs_from_starting_and_failed_outputs() {
        use acheflow_media_api::live::{AppliedScene, FormatStatus, LiveStatus};

        let mut workspace = Workspace {
            server_url: "invalid-test-endpoint".into(),
            ..Default::default()
        };
        let scene = workspace.add_scene(Orientation::Horizontal);
        let next = workspace.add_scene(Orientation::Horizontal);
        workspace
            .scenes
            .iter_mut()
            .find(|scene| scene.id == next)
            .unwrap()
            .name = "Next scene".into();
        let output = |index: usize, state: OutputState, reconnect_attempt: Option<u8>| {
            serde_json::from_value::<OutputStatus>(serde_json::json!({
                "name": format!("Destination {}", index + 1), "index": index,
                "state": state, "reconnect_attempt": reconnect_attempt, "frames": 0,
            }))
            .unwrap()
        };
        let mut status = LiveStatus {
            stop_output_supported: true,
            project_id: Some(workspace.project_id.clone()),
            workspace_id: Some(workspace.id.clone()),
            formats: vec![FormatStatus {
                applied_scene: Some(AppliedScene {
                    id: scene,
                    name: "Program scene".into(),
                }),
                orientation: Orientation::Horizontal,
                time_seconds: 0.0,
                renderer: None,
                error: None,
                frames: 0,
                outputs: vec![
                    output(0, OutputState::Starting, None),
                    output(1, OutputState::Starting, Some(2)),
                    output(2, OutputState::Failed, None),
                    output(3, OutputState::Stopped, None),
                ],
                preview_profiles: vec![],
                audio_buses: vec![],
                audio_sync: vec![],
                render_load: Default::default(),
            }],
            ..Default::default()
        };
        let harness = Rc::new(StatusHarness {
            workspace,
            client: Cell::new(None),
            session: Cell::new(None),
        });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(status_app).with_root_context(harness.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        doc.inner.borrow_mut().set_viewport(Viewport {
            window_size: (390, 800),
            ..Default::default()
        });
        settle(&mut doc);
        let mut client = harness.client.get().unwrap();
        client.connection.set(None);
        client.status.set(Some(status.clone()));
        settle(&mut doc);
        let text = |doc: &DioxusDocument, selector: &str| {
            let dom = doc.inner.borrow();
            let id = dom.query_selector(selector).unwrap().unwrap();
            dom.get_node(id).unwrap().text_content()
        };
        let summary = ".studio-grid > section:first-child > .panel-heading .badge";
        assert_eq!(text(&doc, ".studio-program h3"), "Program preview");
        assert_eq!(
            text(&doc, summary),
            "1 starting · 1 reconnecting · 1 failed · 1 stopped"
        );
        assert_eq!(text(&doc, ".page-heading .stop-button"), "Stop live");
        assert_eq!(
            text(&doc, ".output-status + .output-status .studio-output-state"),
            "Reconnecting · attempt 2"
        );
        let count = |doc: &DioxusDocument, selector| {
            doc.inner
                .borrow()
                .query_selector_all(selector)
                .unwrap()
                .len()
        };
        assert_eq!(count(&doc, ".studio-stop-output"), 2);
        click(&mut doc, "#review-restart-outputs");
        assert_eq!(count(&doc, ".studio-restart-confirmation li"), 4);
        assert!(text(&doc, ".studio-restart-confirmation").contains("Destination 4 · will start"));
        status.formats[0].outputs[3].name = "Renamed destination".into();
        client.status.set(Some(status.clone()));
        settle(&mut doc);
        assert_eq!(
            text(&doc, "#confirm-restart-outputs"),
            "Review updated outputs"
        );
        click(&mut doc, "#confirm-restart-outputs");
        assert!(
            text(&doc, ".studio-restart-confirmation").contains("Renamed destination · will start")
        );
        assert!(!(client.busy)());
        click(&mut doc, "#cancel-restart-outputs");
        assert_eq!(count(&doc, ".studio-restart-confirmation"), 0);
        assert_eq!(count(&doc, ".studio-tab-content > .studio-take-bar"), 1);
        assert!(text(&doc, ".studio-take-bar").contains("Program: Program scene"));
        click(&mut doc, ".studio-draft .field button:nth-of-type(2)");
        assert!(text(&doc, ".studio-take-bar").contains("Next: Next scene"));
        assert_eq!(count(&doc, ".studio-mobile-take[disabled]"), 1);
        doc.inner.borrow_mut().set_viewport(Viewport {
            window_size: (390, 500),
            ..Default::default()
        });
        settle(&mut doc);
        {
            let mut inner = doc.inner.borrow_mut();
            let bar = inner.query_selector(".studio-take-bar").unwrap().unwrap();
            let scroll = inner.query_selector(".studio-scroll").unwrap().unwrap();
            let bar_position = inner.get_node(bar).unwrap().absolute_position(0., 0.);
            assert!(inner.get_node(bar).unwrap().final_layout().size.height > 0.);
            inner.scroll_node_by(scroll, 0., -140., |_| {});
            let pane = inner.get_node(scroll).unwrap();
            assert!(
                pane.scroll_offset().y > 0.,
                "Studio content must scroll in its own pane: {:?}",
                pane.final_layout()
            );
            assert_eq!(
                inner.get_node(bar).unwrap().absolute_position(0., 0.),
                bar_position
            );
        }
        assert_eq!(
            client.status.peek().as_ref().unwrap().formats[0]
                .applied_scene
                .as_ref()
                .unwrap()
                .id,
            scene
        );

        status.formats[0].outputs[0].state = OutputState::Streaming;
        status.formats[0].outputs[3].state = OutputState::Streaming;
        client.status.set(Some(status.clone()));
        settle(&mut doc);
        assert_eq!(text(&doc, ".studio-program h3"), "On air");
        assert_eq!(text(&doc, summary), "2 on air · 1 reconnecting · 1 failed");

        client
            .connection
            .set(Some("Fixture connection loss".into()));
        settle(&mut doc);
        assert_eq!(text(&doc, ".studio-program h3"), "Last confirmed program");
        assert_eq!(text(&doc, summary), "Status unconfirmed");
        assert!(text(&doc, ".studio-take-bar").contains("Last confirmed: Program scene"));

        harness
            .session
            .get()
            .unwrap()
            .write()
            .as_mut()
            .unwrap()
            .device
            .permissions = [P::StudioView].into();
        settle(&mut doc);
        client.connection.set(None);
        client.status.set(Some(status));
        settle(&mut doc);
        assert_eq!(text(&doc, ".studio-program h3"), "On air");
        assert_eq!(count(&doc, ".output-status button"), 0);
        assert_eq!(
            count(
                &doc,
                "#review-restart-outputs, .studio-grid .stop-button, .page-heading button"
            ),
            0
        );
    }

    fn app() -> Element {
        let harness = consume_context::<Rc<Harness>>();
        let project = use_signal(|| harness.workspace.clone());
        let selection = use_signal(|| None);
        crate::live_client::use_live_client(project);
        harness.project.set(Some(project));
        rsx! {
            style {{include_str!("../dashboard.css")}}
            StudioSceneSelector {
                project, orientation:Orientation::Horizontal, selection, running:true, visible:false,
                program:harness.workspace.active(Orientation::Horizontal),
            }
        }
    }

    fn settle(doc: &mut DioxusDocument) {
        for _ in 0..30 {
            if !doc.poll(None) {
                doc.inner.borrow_mut().resolve(0.);
                return;
            }
        }
        panic!("Studio scene selector did not settle");
    }

    fn click(doc: &mut DioxusDocument, selector: &str) {
        let point = {
            let inner = doc.inner.borrow();
            let id = inner.query_selector(selector).unwrap().unwrap();
            inner.get_node(id).unwrap().absolute_position(4., 4.)
        };
        let pointer = |pressed| BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: point.x,
                page_y: point.y,
                screen_x: point.x,
                screen_y: point.y,
                client_x: point.x,
                client_y: point.y,
            },
            button: MouseEventButton::Main,
            buttons: if pressed {
                MouseEventButtons::Primary
            } else {
                MouseEventButtons::None
            },
            mods: Modifiers::empty(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        };
        doc.handle_ui_event(UiEvent::PointerMove(pointer(false)));
        doc.handle_ui_event(UiEvent::PointerDown(pointer(true)));
        doc.handle_ui_event(UiEvent::PointerUp(pointer(false)));
        settle(doc);
    }

    #[tokio::test]
    async fn studio_preview_click_leaves_the_workspace_program_unchanged() {
        let mut workspace = Workspace::default();
        let program = workspace.add_scene(Orientation::Horizontal);
        workspace.add_scene(Orientation::Horizontal);
        let harness = Rc::new(Harness {
            workspace,
            project: Cell::new(None),
        });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness.clone()),
            DocumentConfig {
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../../assets/DejaVuSans.woff2"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner.borrow_mut().set_viewport(Viewport {
            window_size: (1000, 800),
            ..Default::default()
        });
        settle(&mut doc);
        let point = {
            let inner = doc.inner.borrow();
            let id = inner
                .query_selector("button:nth-of-type(2)")
                .unwrap()
                .unwrap();
            inner.get_node(id).unwrap().absolute_position(4., 4.)
        };
        let pointer = |pressed| BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: point.x,
                page_y: point.y,
                screen_x: point.x,
                screen_y: point.y,
                client_x: point.x,
                client_y: point.y,
            },
            button: MouseEventButton::Main,
            buttons: if pressed {
                MouseEventButtons::Primary
            } else {
                MouseEventButtons::None
            },
            mods: Modifiers::empty(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        };
        doc.handle_ui_event(UiEvent::PointerMove(pointer(false)));
        doc.handle_ui_event(UiEvent::PointerDown(pointer(true)));
        doc.handle_ui_event(UiEvent::PointerUp(pointer(false)));
        settle(&mut doc);
        let inner = doc.inner.borrow();
        assert!(
            inner
                .query_selector("button:nth-of-type(2)[aria-pressed='true']")
                .unwrap()
                .is_some()
        );
        assert!(
            inner
                .query_selector(".studio-draft-preview")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            harness
                .project
                .get()
                .unwrap()
                .read()
                .active(Orientation::Horizontal),
            Some(program)
        );
    }
}
