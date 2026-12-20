use super::*;

#[component]
pub fn Sources(mut project: Signal<Workspace>, #[props(default = true)] visible: bool) -> Element {
    let mut copied = use_signal(|| None::<u32>);
    let mut picking = use_signal(|| false);
    let mut expanded = use_signal(std::collections::HashSet::<u32>::new);
    let mut camera_picker = use_signal(|| false);
    let client = use_context::<LiveClient>();
    let connected = use_memo(move || client.status.read().is_some());
    let (camera_scan, camera_inventory, mut refresh_cameras) =
        use_device_inventory(project, connected, "/api/media/cameras", "cameras");
    let (microphone_scan, microphone_inventory, mut refresh_microphones) =
        use_device_inventory(project, connected, "/api/media/microphones", "microphones");
    let (application_scan, application_inventory, mut refresh_applications) = use_device_inventory(
        project,
        connected,
        "/api/media/audio-applications",
        "applications",
    );
    let (mut capabilities, mut rescan_ffmpeg) = use_capabilities(project);
    let checking_srt = capabilities.read().is_none();
    let srt_available = capabilities
        .read()
        .as_ref()
        .is_some_and(|r| r.as_ref().is_ok_and(|caps| caps.srt_input));
    let full = project.read().sources.len() >= 8;
    use_effect(move || {
        if connected() {
            capabilities.restart();
        }
    });
    use_future(move || async move {
        loop {
            crate::scene_preview::pause(4_000).await;
            let picker_open = *picking.peek();
            let workspace = project.peek();
            let camera_visible = picker_open
                || workspace.sources.iter().any(|source| {
                    matches!(
                        source.kind,
                        acheflow_media_api::visual::SourceKind::Camera { .. }
                    ) && expanded.peek().contains(&source.id)
                });
            let microphone_visible = picker_open
                || workspace.sources.iter().any(|source| {
                    matches!(
                        source.kind,
                        acheflow_media_api::visual::SourceKind::Microphone { .. }
                    )
                });
            let application_visible = picker_open
                || workspace.sources.iter().any(|source| {
                    matches!(
                        source.kind,
                        acheflow_media_api::visual::SourceKind::ApplicationAudio { .. }
                    ) && expanded.peek().contains(&source.id)
                });
            if *connected.peek() {
                if camera_visible && *camera_scan.peek() != UseResourceState::Pending {
                    *refresh_cameras.write() += 1;
                }
                if microphone_visible && *microphone_scan.peek() != UseResourceState::Pending {
                    *refresh_microphones.write() += 1;
                }
                if application_visible && *application_scan.peek() != UseResourceState::Pending {
                    *refresh_applications.write() += 1;
                }
            }
        }
    });
    let state = if client.owns() {
        client.status.read().clone()
    } else {
        None
    };
    let activated = state.as_ref().is_some_and(|status| status.activated);
    let toggle_picker = Callback::new(move |()| {
        let opening = !picking();
        picking.set(opening);
        camera_picker.set(false);
        if opening {
            *refresh_cameras.write() += 1;
            *refresh_microphones.write() += 1;
            *refresh_applications.write() += 1;
            capabilities.restart();
        }
    });
    rsx! {
        div {class:"page-heading",h1 {{tr("Sources")}}
            ActionButton {id:"add-source",class:"primary",disabled:full,expanded:picking(),controls:"source-types",onclick:toggle_picker,
                if picking() {{tr("Close source types")}} else {{tr("+ Add source")}}
            }
        }
        if picking() && !full {
            crate::visual_sources::AddSourceOptions{
                project,server_connected:connected(),srt_available,checking_srt,
                on_refresh_ffmpeg:move |_|*rescan_ffmpeg.write()+=1,
                camera_choices:rsx!{
                    CameraChoices{project,open:camera_picker,inventory:camera_inventory,refresh:refresh_cameras,on_add:move |camera:acheflow_media_api::live::CameraDevice|{
                            let mut workspace=project.write();
                            workspace.add_source();
                            if let Some(source)=workspace.sources.last_mut(){
                                source.name=camera.name;
                                source.kind=acheflow_media_api::visual::SourceKind::Camera{device_id:camera.id,mode:None,mirrored:false};
                                source.url.clear();
                                source.key.clear();
                                expanded.write().insert(source.id);
                            }
                            picking.set(false);
                            camera_picker.set(false);
                        }}
                },
                microphone_choices:rsx! {
                    crate::microphone_sources::MicrophoneChoices{
                        project,inventory:microphone_inventory,refresh:refresh_microphones,
                        on_added:move |id|{expanded.write().insert(id);picking.set(false);},
                    }
                },
                application_audio_choices:rsx! {
                    crate::application_audio_sources::ApplicationAudioChoices{
                        project,inventory:application_inventory,refresh:refresh_applications,
                        on_added:move |id|{expanded.write().insert(id);picking.set(false);},
                    }
                },
                on_rtmp:move |_|{if let Some(id)=client.add_source(){expanded.write().insert(id);picking.set(false);}},
                on_srt:move |_|{
                    let mut workspace=project.write();
                    let port=(9000..=65535).find(|port| !workspace.sources.iter().any(|source|
                        matches!(source.kind, acheflow_media_api::visual::SourceKind::Srt { port:used } if used==*port)));
                    if let Some(port)=port {
                        workspace.add_source();
                        if let Some(source)=workspace.sources.last_mut(){
                            source.kind=acheflow_media_api::visual::SourceKind::Srt{port};
                            source.url.clear();
                            expanded.write().insert(source.id);
                        }
                        picking.set(false);
                    }
                },
                on_added:move |_|picking.set(false),
            }
        }
        div {class:"source-actions row",
            if !activated && Action::Apply.allowed() {
                button {disabled:client.media_controls_disabled(),onclick:move |_|client.command(Action::Apply),{tr("Activate workspace sources")}}
            }
            if Action::Deactivate.allowed() {
                button {disabled:client.media_controls_disabled() || !activated,onclick:move |_|client.command(Action::Deactivate),{tr("Deactivate sources")}}
            }
            span {class:"form-help",if let Some(state)=client.status.read().as_ref(){{trf("RTMP listener: {0}", &[&state.rtmp_address])}}}
        }
        if project.read().sources.is_empty(){div {class:"panel empty-state",h3 {{tr("No sources yet")}}p {{tr("Add a source to make it available in scenes.")}}}}
        for source in project.read().sources.iter().filter(|s|s.kind.is_video_input()).cloned().collect::<Vec<_>>() {
            {
            let srt = matches!(source.kind, acheflow_media_api::visual::SourceKind::Srt { .. });
            let camera = matches!(source.kind, acheflow_media_api::visual::SourceKind::Camera { .. });
            let input = state.as_ref().and_then(|s|s.sources.iter().find(|i|i.id==source.id));
            let key_label = if srt {tr("SRT passphrase")}else{tr("RTMP stream key")};
            rsx!{section {key:"{source.id}",class:"panel",
                div {class:"panel-heading",button{class:"destination-toggle",onkeydown:move |event|{if !event.is_auto_repeating() && (event.key()==Key::Named(NamedKey::Enter) || event.key()==Key::Character(" ".into())){event.prevent_default();let mut open=expanded.write();if !open.remove(&source.id){open.insert(source.id);}}},"aria-expanded":expanded.read().contains(&source.id).to_string(),onclick:move |_|{let mut open=expanded.write();if !open.remove(&source.id){open.insert(source.id);}},span{if expanded.read().contains(&source.id){"▾"}else{"▸"}}h2 {"{source.name}"}}
                    span {class:"badge",if camera {{tr("Camera")}} else if srt {"SRT"} else {"RTMP"}}
                    span {class:"badge",if srt && !srt_available {{tr("Unavailable")}} else if input.is_some_and(|s|s.connected){{tr("Connected")}}else if input.is_some_and(|s|s.error.is_some()){{tr("Source error")}}else if input.is_some(){{tr("Waiting for input")}}else{{tr("Inactive")}}}
                    crate::source_settings::OpenSourcePreview {source_id:source.id}
                    crate::source_settings::RemoveSource {project,source_id:source.id}
                }
                div {style:if expanded.read().contains(&source.id){"display:block"}else{"display:none"},
                if visible && expanded.read().contains(&source.id) {
                    crate::source_settings::SourcePreview {source_id:source.id,video:true,activated,input:input.cloned()}
                }
                div {class:"form-grid",
                    crate::source_settings::SourceName {project,source_id:source.id,value:source.name.clone()}
                    if let acheflow_media_api::visual::SourceKind::Srt { port } = source.kind {
                        NumberField {label:tr("UDP port"),value:u32::from(port),min:1024,max:65535,step:1,change:move |port|{if let Some(s)=project.write().sources.iter_mut().find(|s|s.id==source.id){s.kind=acheflow_media_api::visual::SourceKind::Srt{port:port as u16};}}}
                        if let Ok(url) = client.srt_url(port) {
                            div {class:"field",span {{tr("Publisher URL")}},code{"{url}"},button {onclick:move |_|{
                                let connection=project.peek().sources.iter().find(|s|s.id==source.id).and_then(|s| {
                                    let mut url=reqwest::Url::parse(&url).ok()?;
                                    url.query_pairs_mut().append_pair("pbkeylen","16").append_pair("passphrase",&s.key);
                                    Some(url.to_string())
                                });
                                if let Some(connection)=connection {spawn(async move {client.copy_text(connection).await;});}
                            },{tr("Copy URL with passphrase")}}}
                        }
                    } else if !camera {
                        Field {label:tr("RTMP ingest URL"),value:source.url.clone(),change:move |v|{if let Some(s)=project.write().sources.iter_mut().find(|s|s.id==source.id){s.url=v;}}}
                    }
                    if !camera {
                    if !srt && let Err(error) = source.validate_rtmp() {
                        p {class:"field-error",role:"alert",{tr_text(&error)}}
                    }
                    Field {label:tr(key_label),secret:true,value:source.key.clone(),change:move |v|{if let Some(s)=project.write().sources.iter_mut().find(|s|s.id==source.id){s.key=v;}}}
                    div {class:"field",button {onclick:move |_|{let key=project.peek().sources.iter().find(|s|s.id==source.id).map(|s|s.key.clone());if let Some(key)=key {spawn(async move {if client.copy_text(key).await {copied.set(Some(source.id));}});}},if copied()==Some(source.id){{tr("Copied")}}else if srt {{tr("Copy passphrase")}}else{{tr("Copy stream key")}}}button {onclick:move |_|{if let Some(s)=project.write().sources.iter_mut().find(|s|s.id==source.id){s.key=crate::project::new_token();copied.set(None);}},{tr("Generate new key")}}}
                    }
                    if camera && expanded.read().contains(&source.id) {
                        CameraSettings{project,source_id:source.id,inventory:camera_inventory,refresh:refresh_cameras}
                    }
                    if let Some(size)=source.camera_mode_resolution() {
                        div {class:"field",span {{tr("Offline preview size")}}
                            div {class:"readonly-field","{size.width} × {size.height}"}
                        }
                    } else {
                        NumberField {label:tr("Offline preview width"),value:source.resolution.width,min:16,max:((1920*1080/source.resolution.height.max(1)).min(3840)/2)*2,step:2,change:move |v|crate::source_settings::edit_source(project,source.id,SourceEdit::PreviewWidth(v))}
                        NumberField {label:tr("Offline preview height"),value:source.resolution.height,min:16,max:((1920*1080/source.resolution.width.max(1)).min(3840)/2)*2,step:2,change:move |v|crate::source_settings::edit_source(project,source.id,SourceEdit::PreviewHeight(v))}
                    }
                }
                crate::source_settings::SourceCaptureActions {source:source.clone()}
                if let Some(input)=input {
                    div {class:"source-footer",
                        span {{trf("Decoded frames: {0}", &[&input.frames])}}
                        if let Some((width,height))=input.width.zip(input.height) {
                            span {{trf("Incoming: {0} × {1}", &[&width, &height])} if let Some(fps)=input.fps {" / {fps:.2} FPS"}}
                        }
                        if !camera {span {if input.audio{{tr("Audio received")}}else{{tr("No audio received")}}}}
                        for track in &input.audio_tracks {span {{trf("Track {0}: {1} / {2} Hz / {3} ch · ", &[&track.track_id, &track.codec, &track.sample_rate, &track.channels])},if track.active {{tr("receiving")}}else{{tr("waiting")}}}}
                    }
                    if let Some(error)=input.error.as_ref(){p {class:"field-error padded",{tr_text(error)}}}
                }
                div {class:"panel-note",
                    if camera {{tr("The offline test pattern follows the selected capture mode. Auto uses the manual preview size.")}}
                    else {{tr("Offline preview dimensions only size the test pattern while no video is available.")}}
                }
                }
            }}
            }
        }
        crate::microphone_sources::MicrophoneSources{
            project,inventory:microphone_inventory,refresh:refresh_microphones,status:state.clone(),expanded,visible,
        }
        crate::application_audio_sources::ApplicationAudioSources{
            project,inventory:application_inventory,refresh:refresh_applications,status:state,expanded,visible,
        }
        crate::visual_sources::VisualSources{project}
    }
}
pub(crate) type DeviceInventory<T> = Memo<Option<Result<T, String>>>;
type CameraInventory = DeviceInventory<acheflow_media_api::live::CameraInventory>;

fn use_device_inventory<T: Clone + PartialEq + serde::de::DeserializeOwned + 'static>(
    project: Signal<Workspace>,
    connected: Memo<bool>,
    path: &'static str,
    devices: &'static str,
) -> (
    ReadSignal<UseResourceState>,
    DeviceInventory<T>,
    Signal<u32>,
) {
    let refresh = use_signal(|| 0u32);
    let target = use_memo(move || {
        (
            crate::media::server_url(&project.read(), path),
            crate::server_access::identity(),
        )
    });
    let scan = use_resource(move || {
        refresh();
        let scope = target();
        let online = connected();
        async move {
            let result = if online {
                match &scope.0 {
                    Ok(url) => fetch_device_inventory(url, devices).await,
                    Err(error) => Err(error.clone()),
                }
            } else {
                Err("Connect to the workspace server to list devices".into())
            };
            (scope, result)
        }
    });
    // Keep the last response while refreshing the same server. A device ID from
    // another server or access session must never populate this picker.
    let inventory = use_memo(move || {
        let target = target.read();
        scan.read()
            .as_ref()
            .filter(|(scope, _)| scope == &*target)
            .map(|(_, result)| result.clone())
    });
    (scan.state(), inventory, refresh)
}

async fn fetch_device_inventory<T: serde::de::DeserializeOwned>(
    url: &str,
    devices: &str,
) -> Result<T, String> {
    let response = crate::server_access::request(reqwest::Method::GET, url)?
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| format!("Could not reach the server to list {devices}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not list {devices} (HTTP {})",
            response.status().as_u16()
        ));
    }
    response
        .json()
        .await
        .map_err(|_| format!("Invalid {devices} list"))
}

#[component]
fn CameraChoices(
    project: Signal<Workspace>,
    mut open: Signal<bool>,
    inventory: CameraInventory,
    mut refresh: Signal<u32>,
    on_add: EventHandler<acheflow_media_api::live::CameraDevice>,
) -> Element {
    let snapshot = inventory.read();
    let loading = snapshot.is_none();
    if snapshot
        .as_ref()
        .is_some_and(|result| result.as_ref().is_ok_and(|data| !data.supported))
    {
        return rsx! {};
    }
    let devices = snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|data| data.devices.as_slice())
        .unwrap_or_default();
    rsx! {
        div {class:"camera-choice",
            button {id:"camera-source-options", "aria-expanded":open().to_string(),onclick:move |_| {
                let opening=!open();
                open.set(opening);
                if opening && !loading {*refresh.write()+=1;}
            },strong{{tr("Camera")}}span{{tr("Local video capture")}}}
            if open() {
                div {class:"camera-device-list",
                    if loading && devices.is_empty() {p {class:"form-help",{tr("Detecting cameras…")}}}
                    else if let Some(Err(error))=snapshot.as_ref() {p {class:"field-error",{tr_text(error)}}}
                    else if devices.is_empty() {p {class:"form-help",{tr("No cameras detected on the server.")}}}
                    for (index, camera) in devices.iter().enumerate() {
                        {
                            let added=camera_assigned(&project.read(), &camera.id, None);
                            let label=camera_name(devices,index);
                            let camera=camera.clone();
                            rsx!{button{key:"{camera.id}",disabled:loading||added,onclick:move |_|on_add.call(camera.clone()),"{label}",if added{span{{tr("Already added")}}}}}
                        }
                    }
                    button{disabled:loading,onclick:move |_| *refresh.write()+=1,{tr("Refresh cameras")}}
                }
            }
        }
    }
}

fn camera_assigned(workspace: &Workspace, id: &str, except: Option<u32>) -> bool {
    use acheflow_media_api::visual::SourceKind;
    workspace.sources.iter().any(|source| {
        Some(source.id) != except
            && matches!(&source.kind, SourceKind::Camera { device_id, .. } if device_id == id)
    })
}

fn camera_name(devices: &[acheflow_media_api::live::CameraDevice], index: usize) -> String {
    let name = &devices[index].name;
    if devices.iter().filter(|device| &device.name == name).count() > 1 {
        format!("{name} ({})", index + 1)
    } else {
        name.clone()
    }
}

#[component]
fn CameraSettings(
    mut project: Signal<Workspace>,
    source_id: u32,
    inventory: CameraInventory,
    mut refresh: Signal<u32>,
) -> Element {
    use acheflow_media_api::visual::SourceKind;
    let workspace = project.read();
    let Some(SourceKind::Camera {
        device_id,
        mode,
        mirrored,
    }) = workspace
        .sources
        .iter()
        .find(|source| source.id == source_id)
        .map(|source| source.kind.clone())
    else {
        return rsx! {};
    };
    let snapshot = inventory.read();
    let loading = snapshot.is_none();
    let devices = snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|inventory| inventory.devices.as_slice())
        .unwrap_or_default();
    let active = devices.iter().position(|device| device.id == device_id);
    let device_value = active
        .map(|index| camera_name(devices, index))
        .unwrap_or_else(|| tr("Saved camera unavailable").into());
    let device_options = devices
        .iter()
        .enumerate()
        .filter(|(_, device)| !camera_assigned(&workspace, &device.id, Some(source_id)))
        .map(|(index, device)| (camera_name(devices, index), device.id.clone()))
        .collect::<Vec<_>>();
    let modes = active
        .map(|index| devices[index].modes.as_slice())
        .unwrap_or_default();
    let mut mode_options = vec![(tr("Auto").to_owned(), None)];
    for mode in modes {
        let label = format!("{} × {} · {:.2} FPS", mode.width, mode.height, mode.fps());
        let label = if mode_options.iter().any(|(choice, _)| *choice == label) {
            trf(
                "{0} ({1}/{2} s)",
                &[&label, &mode.duration_value, &mode.duration_scale],
            )
        } else {
            label
        };
        mode_options.push((label, Some(*mode)));
    }
    let mode_value = mode_options
        .iter()
        .find(|(_, choice)| *choice == mode)
        .map(|(label, _)| label.clone())
        .unwrap_or_else(|| tr("Saved mode unavailable").into());
    let mode_device_id = device_id.clone();
    let mirror_device_id = device_id.clone();
    let device_labels = device_options
        .iter()
        .map(|(label, _)| label.clone())
        .collect();
    let mode_labels = mode_options
        .iter()
        .map(|(label, _)| label.clone())
        .collect();
    rsx! {
        div {class:"field",
            if loading {
                span {{tr("Camera device")}}
                p {class:"form-help",{tr("Detecting cameras…")}}
            } else {
                crate::extension_panel::PanelSelect {label:tr("Camera device"),value:device_value,options:device_labels,onselect:move |label:String|{
                    let Some((_, next))=device_options.iter().find(|(choice, _)| *choice==label) else {return};
                    if camera_assigned(&project.peek(), next, Some(source_id)) {return;}
                    if let Some(source)=project.write().sources.iter_mut().find(|source|source.id==source_id)
                        && let SourceKind::Camera{device_id,mode,..}=&mut source.kind
                        && device_id!=next {
                        device_id.clone_from(next);
                        *mode=None;
                    }
                }}
                if let Some(Err(error))=snapshot.as_ref(){span{class:"field-error",{tr_text(error)}}}
            }
            button{disabled:loading,onclick:move |_| *refresh.write()+=1,{tr("Refresh cameras")}}
        }
        if loading {
            div{class:"field",span{{tr("Capture mode")}},p{class:"form-help",{tr("Reading camera modes…")}}}
        } else {
            crate::extension_panel::PanelSelect {label:tr("Capture mode"),value:mode_value,options:mode_labels,onselect:move |label:String|{
                let Some((_, next))=mode_options.iter().find(|(choice, _)| *choice==label) else {return};
                crate::source_settings::change_camera_settings(project, source_id, &mode_device_id, |mode, _| *mode = *next);
            }}
        }
        div {class:"field",
            span{{tr("Mirror horizontally")}}
            button{
                class:if mirrored {"selected"}else{""},
                role:"switch","aria-label":tr("Mirror horizontally"),"aria-checked":mirrored.to_string(),
                onclick:move |_|{
                    crate::source_settings::change_camera_settings(project, source_id, &mirror_device_id, |_, mirrored| {
                        *mirrored = !*mirrored;
                    });
                },
                if mirrored {{tr("On")}} else {{tr("Off")}}
            }
        }
    }
}

#[cfg(test)]
mod camera_discovery_tests {
    use super::*;
    use acheflow_media_api::live::{CameraDevice, CameraInventory};
    use blitz_dom::{Document, DocumentConfig};
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Harness {
        refresh: Cell<Option<Signal<u32>>>,
        open: Cell<Option<Signal<bool>>>,
    }

    fn app() -> Element {
        let harness = use_context::<Rc<Harness>>();
        let refresh = use_signal(|| 0);
        harness.refresh.set(Some(refresh));
        let project = use_signal(Workspace::default);
        let open = use_signal(|| true);
        harness.open.set(Some(open));
        let scan = use_resource(move || {
            let attempt = refresh();
            async move {
                if attempt == 0 {
                    return Err("Camera inventory temporarily unavailable".to_owned());
                }
                if attempt == 2 {
                    std::future::pending::<()>().await;
                }
                Ok(CameraInventory {
                    supported: true,
                    devices: vec![CameraDevice {
                        id: "virtual-camera".into(),
                        name: "OBS Virtual Camera".into(),
                        modes: Vec::new(),
                    }],
                })
            }
        });
        let inventory = use_memo(move || scan.read().clone());
        rsx! {
            style {{include_str!("../dashboard.css")}}
            div {id:"picker-grid", class:"source-types",
                button {id:"rtmp-card","RTMP"}
                CameraChoices {project,open,inventory,refresh,on_add:|_|{}}
                button {"Chat"}
            }
            button {id:"apply-sources","Activate workspace sources"}
        }
    }

    fn settle(doc: &mut dioxus_native::DioxusDocument) {
        for _ in 0..40 {
            if !doc.poll(None) {
                doc.inner.borrow_mut().resolve(0.);
                return;
            }
        }
        panic!("camera inventory UI did not settle");
    }

    fn inventory_text(doc: &dioxus_native::DioxusDocument) -> String {
        let document = doc.inner.borrow();
        let node = document
            .query_selector(".camera-device-list")
            .unwrap()
            .unwrap();
        document.get_node(node).unwrap().text_content()
    }

    #[tokio::test]
    async fn camera_inventory_recovers_without_reflowing_the_grid() {
        let harness = Rc::new(Harness::default());
        let mut doc = dioxus_native::DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        assert!(inventory_text(&doc).contains("Camera inventory temporarily unavailable"));
        assert!(inventory_text(&doc).contains("Refresh cameras"));
        harness.open.get().unwrap().set(false);
        settle(&mut doc);
        let layout = |doc: &dioxus_native::DioxusDocument| {
            let dom = doc.inner.borrow();
            ["#rtmp-card", "#picker-grid", "#apply-sources"].map(|selector| {
                let id = dom.query_selector(selector).unwrap().unwrap();
                *dom.get_node(id).unwrap().final_layout()
            })
        };
        let closed = layout(&doc);
        harness.open.get().unwrap().set(true);
        harness.refresh.get().unwrap().set(1);
        settle(&mut doc);
        assert!(inventory_text(&doc).contains("OBS Virtual Camera"));
        assert_eq!(layout(&doc), closed);
        harness.refresh.get().unwrap().set(2);
        settle(&mut doc);
        assert!(inventory_text(&doc).contains("OBS Virtual Camera"));
        assert_eq!(layout(&doc), closed);
    }
}
