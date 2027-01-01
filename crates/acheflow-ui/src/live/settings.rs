use super::*;

#[component]
pub(super) fn Settings(mut project: Signal<Workspace>) -> Element {
    let client = use_context::<LiveClient>();
    let limit = client
        .status
        .read()
        .as_ref()
        .and_then(|status| status.egress_limit_kbps);
    let workspace = project.read();
    let estimate = crate::egress::Estimate::from_outputs(
        Orientation::ALL
            .into_iter()
            .flat_map(|orientation| &workspace.stream(orientation).outputs)
            .filter(|output| output.enabled)
            .map(|output| Some(output.stream_bitrate_kbps())),
    );
    let (capabilities, _) = use_capabilities(project);
    let snapshot = capabilities.read().clone();
    let available = snapshot.as_ref().and_then(|r| r.as_ref().ok()).cloned();
    rsx! {
        div {class:"page-heading",div {h1 {{tr("Stream settings")}}p {{tr("Separate canvases and outputs for each format.")}}}}
        crate::video_preview::PreviewRate {}
        for orientation in Orientation::ALL {
            StreamSettings {key:"{orientation.label()}",project,orientation,capabilities:available.clone(),estimate,limit}
        }
    }
}
#[component]
fn StreamSettings(
    mut project: Signal<Workspace>,
    orientation: Orientation,
    capabilities: Option<MediaCapabilities>,
    #[props(default)] estimate: crate::egress::Estimate,
    #[props(default)] limit: Option<u32>,
) -> Element {
    let stream = project.read().stream(orientation).clone();
    let mut expanded = use_signal(|| None::<usize>);
    let client = use_context::<LiveClient>();
    let sync = try_consume_context::<crate::workspace_sync::WorkspaceSync>();
    let saved = sync.and_then(|sync| sync.saved_stream(orientation));
    let saved_count = saved.as_ref().map(|stream| stream.outputs.len());
    let owned = client.owns();
    let editing_local = sync.is_some_and(|sync| !(sync.following)());
    let can_edit_list = saved_count.map_or(!owned || editing_local, |count| {
        count <= stream.outputs.len()
    });
    let can_add_output =
        can_edit_list && saved_count.is_none_or(|count| count == stream.outputs.len());
    let can_save_canvas = saved
        .as_ref()
        .is_some_and(|saved| stream.base != saved.base || stream.fps != saved.fps);
    let canvas_edit = FormatSettingsEdit::Canvas {
        base: stream.base.clone(),
        fps: stream.fps,
    };
    let running = client.owns()
        && client.status.read().as_ref().is_some_and(|status| {
            status
                .formats
                .iter()
                .any(|format| format.orientation == orientation)
        });
    let busy = (client.busy)() || (client.scoped_pending)();
    let sizes = if orientation == Orientation::Horizontal {
        ["1280x720", "1920x1080", "2560x1440", "3840x2160"]
    } else {
        ["720x1280", "1080x1920", "1440x2560", "2160x3840"]
    };
    rsx! {section {class:"panel",
        div {class:"panel-heading",h2 {{tr(orientation.label())}}span {class:"badge","FFmpeg"}}
        div {class:"form-grid",
            Choice {label:tr("Base canvas"),value:format!("{}x{}",stream.base.width,stream.base.height),choices:sizes.into_iter().map(String::from).collect(),change:move |v:String|{if let Some(r)=resolution(&v){project.write().resize_base(orientation,r);}}}
            NumberField {label:tr("Base width"),value:stream.base.width,change:move |v:u32|{if (16..=7680).contains(&v) && v.is_multiple_of(2){let mut r=project.read().stream(orientation).base.clone();r.width=v;project.write().resize_base(orientation,r);}}}
            NumberField {label:tr("Base height"),value:stream.base.height,change:move |v:u32|{if (16..=7680).contains(&v) && v.is_multiple_of(2){let mut r=project.read().stream(orientation).base.clone();r.height=v;project.write().resize_base(orientation,r);}}}
            FrameRateInput {value:stream.fps,change:move |v|project.write().stream_mut(orientation).fps=v}
        }
        if saved.is_some() {
            div {class:"row padded",
                button {disabled:running || busy || !can_save_canvas, onclick:move |_|client.save_format_settings(orientation, canvas_edit.clone()),{tr("Save canvas and FPS")}}
            }
        }
        if running {
            p {class:"form-help", {tr("Stop this format in Studio to save its canvas or change its destination list.")}}
        }
        div {class:"panel-heading",h2 {{tr("Restream outputs")}}button {class:"primary",disabled:running || busy || !can_add_output,onclick:move |_|{let size=project.read().stream(orientation).base.clone();project.write().stream_mut(orientation).outputs.push(Output{ protocol: Default::default(),name:"New destination".into(),url:String::new(),key:String::new(),resolution:size,quality:"Standard".into(),codec:"h264".into(),encoder:None,bitrate_kbps:4500-acheflow_media_api::live::LIVE_AUDIO_BITRATE_KBPS,audio_bitrate_kbps:acheflow_media_api::live::LIVE_AUDIO_BITRATE_KBPS, bitrate_mode: Default::default(),keyframe_interval_secs:2,enabled:true,audio:Default::default()});expanded.set(Some(project.peek().stream(orientation).outputs.len()-1));},{tr("+ Output")}}}
        if !stream.outputs.is_empty() {
            div {class:"padded",crate::egress::Budget {estimate, limit}}
        }
        for (index,out) in stream.outputs.iter().enumerate() {
            {
                let saved_output = saved.as_ref().and_then(|saved| saved.outputs.get(index));
                let is_saved = saved_output.is_some();
                let is_new = saved.is_some() && !is_saved;
                let previous_enabled = saved_output.map_or(out.enabled, |saved| saved.enabled);
                rsx! {
            div {key:"{index}",class:"output-config",
                div {class:"panel-heading destination-heading",
                    button {class:"destination-toggle","aria-expanded":(expanded()==Some(index)).to_string(),onclick:move |_|expanded.set(if expanded()==Some(index){None}else{Some(index)}),
                        span {if expanded()==Some(index){"▾"}else{"▸"}} strong {"{out.name}"}
                    }
                    span {class:"destination-summary",{trf("{0} × {1} · {2} · {3} kbps", &[&out.resolution.width, &out.resolution.height, &out.bitrate_mode.label(), &out.stream_bitrate_kbps()])}}
                    span {class:"badge","{out.protocol.label()}"}
                    span {class:"badge",if is_new {{tr("Unsaved")}} else if previous_enabled {{tr("Enabled")}}else{{tr("Disabled")}}}
                    button {disabled:running || busy || !can_edit_list,onclick:move |_|{
                        expanded.set(None);
                        if is_saved {
                            client.save_format_settings(orientation, FormatSettingsEdit::RemoveOutput {index});
                        } else {
                            project.write().stream_mut(orientation).outputs.remove(index);
                        }
                    },{tr("Remove")}}
                }
                if expanded()==Some(index) {
                    {
                        let target = OutputTarget {orientation, index};
                        let (url_label, key_label) = match out.protocol {
                            OutputProtocol::Rtmp => ("RTMP URL", "Stream key"),
                            OutputProtocol::Srt => ("SRT receiver URL", "SRT passphrase (optional)"),
                        };
                        let can_save = is_saved && sync.is_some_and(|sync| sync.changed_output_profile(target).is_some());
                        let profile = OutputProfile::of(out);
                        rsx! {div {class:"form-grid",
                    Field {label:tr("Destination"),value:out.name.clone(),change:move |v|project.write().stream_mut(orientation).outputs[index].name=v}
                    Choice {label:tr("Output protocol"),value:out.protocol.label().to_owned(),
                        choices:OutputProtocol::ALL.into_iter().map(|protocol|protocol.label().to_owned()).collect(),
                        change:move |value:String| {
                            let Some(protocol)=OutputProtocol::ALL.into_iter().find(|protocol|protocol.label()==value) else {return};
                            let mut workspace=project.write();
                            let out=&mut workspace.stream_mut(orientation).outputs[index];
                            if out.protocol != protocol {
                                out.protocol=protocol;
                                out.url.clear();
                                out.key.clear();
                                if !protocol.video_codecs().contains(&out.codec.as_str()) {
                                    out.codec="h264".into();
                                    out.encoder=None;
                                }
                            }
                        }
                    }
                    Field {label:tr(url_label),value:out.url.clone(),change:move |v|project.write().stream_mut(orientation).outputs[index].url=v}
                    Field {label:tr(key_label),secret:true,value:out.key.clone(),change:move |v|project.write().stream_mut(orientation).outputs[index].key=v}
                    if out.protocol==OutputProtocol::Srt {
                        p {class:"form-help",{tr("SRT caller · MPEG-TS. Enter srt://host:port. Optional URL settings: latency in microseconds and streamid.")}}
                    }
                    NumberField {label:tr("Output width"),value:out.resolution.width,change:move |v|project.write().stream_mut(orientation).outputs[index].resolution.width=v}
                    NumberField {label:tr("Output height"),value:out.resolution.height,change:move |v|project.write().stream_mut(orientation).outputs[index].resolution.height=v}
                    Choice {label:tr("Quality"),value:out.quality.clone(),choices:["Low","Standard","High","Custom"].into_iter().map(String::from).collect(),localize_options:true,change:move |q:String|{let mut p=project.write();let out=&mut p.stream_mut(orientation).outputs[index];out.bitrate_kbps=match q.as_str(){"Low"=>2500,"High"=>8000,"Standard"=>4500,_=>out.stream_bitrate_kbps()}-out.audio_bitrate_kbps;out.quality=q;}}
                    Choice {label:tr("Bitrate mode"),value:out.bitrate_mode.label(),choices:vec!["CBR".into(),"VBR".into()],change:move |v:String|project.write().stream_mut(orientation).outputs[index].bitrate_mode=if v=="CBR"{BitrateMode::Cbr}else{BitrateMode::Vbr}}
                    BitrateFields {video:out.bitrate_kbps,audio:out.audio_bitrate_kbps,change:move |(video,audio)|{let mut p=project.write();let out=&mut p.stream_mut(orientation).outputs[index];if out.stream_bitrate_kbps()!=video+audio{out.quality="Custom".into();}out.bitrate_kbps=video;out.audio_bitrate_kbps=audio;}}
                    NumberField {label:tr("Keyframe interval (seconds)"),value:out.keyframe_interval_secs,min:1,max:20,change:move |v|project.write().stream_mut(orientation).outputs[index].keyframe_interval_secs=v}
                    EncoderPicker {project,orientation,index,capabilities:capabilities.clone()}
                    Choice {label:tr("Output at next start"),disabled:busy || !can_edit_list || (is_saved && running),value:if previous_enabled {"Enabled"}else{"Disabled"},choices:vec!["Enabled".into(),"Disabled".into()],localize_options:true,change:move |v:String|{
                        let enabled = v=="Enabled";
                        if enabled == previous_enabled {
                            return;
                        }
                        if is_saved {
                            client.save_format_settings(orientation, FormatSettingsEdit::SetOutputEnabled {index,enabled});
                        } else {
                            project.write().stream_mut(orientation).outputs[index].enabled=enabled;
                        }
                    }}
                }
                div {class:"row padded",
                    if is_new {
                        button {disabled:busy || running || saved_count!=Some(index), onclick:move |_|client.save_format_settings(orientation, FormatSettingsEdit::AddOutput {index,profile:profile.clone(),enabled:previous_enabled}),{tr("Save new output")}}
                    } else if is_saved {
                        button {disabled:busy || !can_save, onclick:move |_|client.save_output_profile(target),{tr("Save output profile")}}
                    }
                }
                if is_saved && running {
                    p {class:"form-help padded",{tr("Restart this output in Studio to use saved encoder settings.")}}
                }
                    }
                    }
                }
            }}
            }
        }
        if stream.outputs.is_empty(){div {class:"empty-state",p {{tr("No outputs configured for this format.")}}}}
        div {class:"panel-note",{tr("Changing the base canvas resizes matching scenes and scales their layers. Output dimensions are independent. Video encoders come from the server FFmpeg. Audio profile: AAC.")}}
    }}
}
