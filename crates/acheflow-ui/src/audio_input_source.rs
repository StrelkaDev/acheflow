use crate::{
    localization::{tr, tr_text},
    project::Workspace,
    server_settings::ActionButton,
    source_settings::{
        OpenSourcePreview, RemoveSource, SourceCaptureActions, SourceName, SourcePreview,
    },
};
use acheflow_media_api::{live::SourceStatus, workspace::Source};
use dioxus_native::prelude::*;
use std::collections::HashSet;

#[component]
pub(crate) fn AudioInputSource(
    project: Signal<Workspace>,
    source: Source,
    kind: &'static str,
    route_hint: &'static str,
    input: Option<SourceStatus>,
    activated: bool,
    visible: bool,
    mut expanded: Signal<HashSet<u32>>,
    children: Element,
) -> Element {
    let id = source.id;
    let open = expanded.read().contains(&id);
    let track = input
        .as_ref()
        .and_then(|input| input.audio_tracks.iter().find(|track| track.track_id == 0));
    rsx! {
        section {class:"panel",
            div {class:"panel-heading",
                ActionButton {class:"destination-toggle",expanded:open,onclick:move |_|{
                    let mut expanded=expanded.write();
                    if !expanded.remove(&id) {expanded.insert(id);}
                },
                    span {if open {"▾"} else {"▸"}}
                    h2 {"{source.name}"}
                }
                span {class:"badge",{tr(kind)}}
                span {class:"badge",
                    if track.is_some_and(|track|track.active) {{tr("Receiving")}}
                    else if input.as_ref().is_some_and(|input|input.error.is_some()) {{tr("Source error")}}
                    else if input.is_some() {{tr("Waiting for input")}}
                    else {{tr("Inactive")}}
                }
                OpenSourcePreview {source_id:id}
                RemoveSource {project,source_id:id}
            }
            div {hidden:!open,
                div {class:"form-grid",
                    SourceName {project,source_id:id,value:source.name.clone()}
                    {children}
                }
                SourceCaptureActions {source}
                if let Some(error)=input.as_ref().and_then(|input|input.error.as_ref()) {
                    p {class:"field-error padded",{tr_text(error)}}
                }
                if visible && open {
                    SourcePreview {source_id:id,video:false,activated,input}
                }
                p {class:"panel-note",{tr(route_hint)}}
            }
        }
    }
}
