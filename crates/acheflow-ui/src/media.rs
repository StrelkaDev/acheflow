use crate::localization::{tr, tr_text, trf};
use crate::{
    project::{Orientation, OutputProtocol, Workspace},
    server_settings::ActionButton,
};
use acheflow_media_api::{MediaCapabilities, MediaType, codec_label};
use dioxus_native::prelude::*;

type Capabilities = Resource<Result<MediaCapabilities, String>>;

#[derive(Clone, Copy)]
struct EncoderDiscovery(Capabilities, Signal<u32>);

pub(crate) fn provide_encoder_discovery(project: Signal<Workspace>) {
    let (capabilities, revision) = use_encoder_discovery(project);
    use_context_provider(|| EncoderDiscovery(capabilities, revision));
}

#[cfg(target_arch = "wasm32")]
static HOSTED_SERVER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// A UI served by an Acheflow server stays attached to that server. A static
/// web client (no local live API) and the native app choose per-workspace URLs.
#[cfg(target_arch = "wasm32")]
pub async fn detect_hosted_server() {
    let Ok(origin) = default_server_url() else {
        return;
    };
    let status = reqwest::Client::new()
        .get(format!("{origin}/api/server/info"))
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await;
    // Static hosts return a 404 or serve their HTML fallback for the API path.
    // A failed probe must not expose the dashboard when the server is restarting.
    let looks_static = match status {
        Ok(response) if response.status().is_success() => response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/html")),
        Ok(response) => response.status() == reqwest::StatusCode::NOT_FOUND,
        Err(_) => false,
    };
    if !looks_static {
        let _ = HOSTED_SERVER.set(origin);
    }
}

pub fn can_choose_server() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        HOSTED_SERVER.get().is_none()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        true
    }
}

pub fn use_capabilities(project: Signal<Workspace>) -> (Capabilities, Signal<u32>) {
    if let Some(EncoderDiscovery(capabilities, revision)) = try_consume_context() {
        return (capabilities, revision);
    }
    use_encoder_discovery(project)
}

fn use_encoder_discovery(project: Signal<Workspace>) -> (Capabilities, Signal<u32>) {
    let revision = use_signal(|| 0u32);
    let mut handled_revision = use_signal(|| 0u32);
    let endpoint = use_memo(move || server_url(&project.read(), "/api/media/capabilities"));
    let capabilities = use_resource(move || {
        let _ = crate::server_access::identity();
        let _ = crate::server_settings::selected_server_process();
        let visible = encoders_visible();
        let next = revision();
        let refresh = next != *handled_revision.peek();
        if refresh {
            handled_revision.set(next);
        }
        let url = endpoint();
        async move {
            if visible {
                fetch(url?, refresh).await
            } else {
                Ok(MediaCapabilities::default())
            }
        }
    });
    (capabilities, revision)
}

pub(crate) fn encoders_visible() -> bool {
    use acheflow_media_api::access::Permission as P;
    crate::server_access::section_allowed(&[
        P::StudioView,
        P::ScenesManage,
        P::MediaManage,
        P::RelayManage,
    ])
}

async fn fetch(url: String, refresh: bool) -> Result<MediaCapabilities, String> {
    let method = if refresh {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    crate::server_access::request(method, &url)?
        .timeout(std::time::Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| trf("Cannot reach media server: {0}", &[&e]))?
        .error_for_status()
        .map_err(|e| trf("Media API failed: {0}", &[&e]))?
        .json()
        .await
        .map_err(|e| trf("Invalid media API response: {0}", &[&e]))
}

#[component]
pub fn FfmpegStatus(capabilities: Capabilities, mut refresh: Signal<u32>) -> Element {
    use acheflow_media_api::access::Permission;
    let mut inventory = use_signal(|| false);
    let loading = *capabilities.state().read() == UseResourceState::Pending;
    let snapshot = capabilities.read().clone();
    rsx! {section {class:"ffmpeg-status",
        div {class:"panel-heading",h3 {"FFmpeg"}div {class:"row",
            if crate::server_access::allows(Permission::MediaManage) {
                ActionButton {disabled:loading,onclick:move |_| {*refresh.write()+=1;},if loading {{tr("Detecting…")}}else{{tr("Refresh encoders")}}}
            }
            ActionButton {expanded:Some(inventory()),onclick:move |_|inventory.set(!inventory()),if inventory(){{tr("Hide inventory")}}else{{tr("Encoder inventory")}}}
        }}
        div {class:"padded",
            if let Some(Ok(caps))=snapshot.as_ref() {
                if caps.available {
                    strong {{caps.version.as_deref().unwrap_or("FFmpeg")}}
                    p {{trf("{0} video encoders · {1} audio encoders", &[&caps.encoders.iter().filter(| e | e.media_type == MediaType::Video).count(), &caps.encoders.iter().filter(| e | e.media_type == MediaType::Audio).count()])}}
                    p {if caps.rtmp_output && caps.flv_muxer {{tr("RTMP output / FLV muxer detected")}}else{{tr("This FFmpeg build cannot publish RTMP / FLV")}}}
                    p {if caps.srt_output {{tr("SRT output / MPEG-TS muxer detected")}}else{{tr("This FFmpeg build cannot publish SRT / MPEG-TS")}}}
                    p {class:"form-help",{tr("Software / Hardware types are reported by FFmpeg. Hardware availability is checked when encoding starts.")}}
                    if inventory() {div {class:"encoder-inventory",role:"table","aria-label":tr("FFmpeg encoders"),
                        for encoder in caps.encoders.iter() {div {class:"encoder-inventory-row",role:"row",
                            span {role:"cell","{encoder.name}"}span {role:"cell","{encoder.codec}"}span {role:"cell",if encoder.media_type!=MediaType::Video {"—"}else if encoder.hardware {{tr("Hardware")}}else{{tr("Software")}}}span {role:"cell","{encoder.description}" if encoder.accepts_yuv420p==Some(false) {{tr(" · unavailable for Studio output")}}}
                        }}
                    }}
                }else {p {role:"alert",class:"field-error",{{caps.error.as_deref().unwrap_or("FFmpeg is unavailable on the server")}}}}
            }else if let Some(Err(error))=snapshot.as_ref() {p {role:"alert",class:"field-error",{tr_text(error)}}}
            else {p {{tr("Reading encoders from the media server…")}}}
        }
    }}
}

#[component]
pub fn EncoderPicker(
    mut project: Signal<Workspace>,
    orientation: Orientation,
    index: usize,
    capabilities: Option<MediaCapabilities>,
) -> Element {
    let Some(output) = project
        .read()
        .stream(orientation)
        .outputs
        .get(index)
        .cloned()
    else {
        return rsx! {};
    };
    rsx! {
        VideoEncoderPicker {codec:output.codec,encoder:output.encoder,protocol:output.protocol,capabilities,
            onchange:move|(codec,encoder)|{
                let mut workspace = project.write();
                if let Some(output)=workspace.stream_mut(orientation).outputs.get_mut(index) {
                    output.codec = codec;
                    output.encoder = encoder;
                }
            }}
    }
}

#[component]
pub(crate) fn VideoEncoderPicker(
    codec: String,
    encoder: Option<String>,
    protocol: OutputProtocol,
    capabilities: Option<MediaCapabilities>,
    #[props(default)] disabled: bool,
    onchange: EventHandler<(String, Option<String>)>,
) -> Element {
    let offered = capabilities
        .as_ref()
        .map(|caps| caps.output_codecs(protocol))
        .unwrap_or_default();
    let encoders = capabilities
        .as_ref()
        .map(|caps| caps.video_encoders(&codec).collect::<Vec<_>>())
        .unwrap_or_default();
    let codec_available = offered.contains(&codec);
    let selected = capabilities
        .as_ref()
        .and_then(|caps| caps.resolve_video_encoder(&codec, encoder.as_deref()).ok());
    let hardware_selected = selected.is_some_and(|encoder| encoder.hardware);
    let types = [false, true].map(|hardware| {
        (
            hardware,
            capabilities
                .as_ref()
                .and_then(|caps| caps.preferred_video_encoder(&codec, hardware)),
        )
    });
    let encoder_available = encoder
        .as_ref()
        .is_none_or(|name| encoders.iter().any(|entry| &entry.name == name));
    rsx! {
        div {class:"field codec-picker",
            span {{tr("Video codec")}}
            div {class:"row",role:"group","aria-label":tr("Video codec"),
                for offered_codec in offered {
                    {
                        let same = codec == offered_codec;
                        let next = capabilities.as_ref().and_then(|caps|
                            caps.preferred_video_encoder(&offered_codec,hardware_selected)
                                .or_else(||caps.resolve_video_encoder(&offered_codec,None).ok())
                        ).map(|entry|entry.name.clone());
                        let label = codec_label(&offered_codec).to_owned();
                        rsx! {ActionButton {class:if same {"selected"}else{""},disabled,pressed:same,
                            onclick:move |_|onchange.call((offered_codec.clone(),next.clone())),"{label}"}}
                    }
                }
            }
            if codec_available {
                span {{tr("Encoding type")}}
                div {class:"row",role:"group","aria-label":tr("Encoding type"),
                    for (hardware,preferred) in types {
                        {
                            let name = preferred.map(|entry|entry.name.clone());
                            let codec = codec.clone();
                            let is_selected=selected.is_some_and(|entry|entry.hardware==hardware);
                            let label=if hardware {tr("Hardware")}else{tr("Software (CPU)")};
                            rsx! {ActionButton {disabled:disabled||name.is_none(),class:if is_selected{"selected"}else{""},
                                aria_label:label,pressed:is_selected,
                                onclick:move |_|{if let Some(name)=&name {onchange.call((codec.clone(),Some(name.clone())));}},
                                "{label}"}}
                        }
                    }
                }
                span {{tr("FFmpeg encoder")}}
                div {class:"row",role:"group","aria-label":tr("FFmpeg video encoder"),
                    for entry in encoders.iter().filter(|entry|selected.is_none_or(|selection|selection.hardware==entry.hardware)) {
                        {
                            let name = entry.name.clone();
                            let codec = codec.clone();
                            let is_selected = selected.is_some_and(|selection|selection.name==entry.name);
                            rsx! {ActionButton {class:if is_selected {"selected"}else{""},disabled,pressed:is_selected,
                                aria_label:entry.name.clone(),
                                onclick:move |_|onchange.call((codec.clone(),Some(name.clone()))),
                                span {title:entry.description.clone(),"{entry.name}"} }}
                        }
                    }
                }
                if let Some(entry)=selected {
                    span {class:"form-help",{trf("Selected: {0} · ", &[&entry.name])},if entry.hardware {{tr("Hardware")}}else{{tr("Software")}},if encoder.is_none() {{tr(" (automatic default)")}}}
                }
                if !encoders.iter().any(|entry|entry.hardware) {
                    span {class:"form-help",{tr("No hardware encoder detected for this codec.")}}
                }
                if protocol==OutputProtocol::Rtmp && codec!="h264" {
                    span {class:"form-help",{tr("Enhanced RTMP · destination must support this codec")}}
                }
            } else {
                span {class:"field-error",role:"status",{trf("Saved codec: {0}. No matching {1} encoder detected on this server.", &[&codec_label(& codec), &protocol.label()])}}
            }
            if !encoder_available {
                span {class:"field-error",role:"status",{tr("Saved encoder is unavailable on this server. Choose another encoder.")}}
            }
        }
    }
}

pub fn default_server_url() -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    let base = web_sys::window()
        .ok_or("No browser window")?
        .location()
        .origin()
        .map_err(|e| format!("{e:?}"))?;
    #[cfg(not(target_arch = "wasm32"))]
    let base =
        std::env::var("ACHEFLOW_SERVER_URL").unwrap_or_else(|_| "http://127.0.0.1:21295".into());
    acheflow_media_api::workspace::normalize_server_url(&base)
}

pub fn server_url(workspace: &Workspace, path: &str) -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    let hosted = HOSTED_SERVER.get().map(String::as_str);
    #[cfg(not(target_arch = "wasm32"))]
    let hosted = None;
    resolve_server_url(workspace, path, hosted)
}

fn resolve_server_url(
    workspace: &Workspace,
    path: &str,
    hosted: Option<&str>,
) -> Result<String, String> {
    if let Some(base) = hosted {
        return Ok(format!("{base}{path}"));
    }
    let base = if workspace.server_url.is_empty() {
        default_server_url()?
    } else {
        acheflow_media_api::workspace::normalize_server_url(&workspace.server_url)?
    };
    Ok(format!("{base}{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_api_paths_use_the_workspaces_server_and_proxy_prefix() {
        let first = Workspace {
            server_url: "https://first.example:8443/acheflow/".into(),
            ..Workspace::default()
        };
        let second = Workspace {
            server_url: "http://[::1]:21296".into(),
            ..Workspace::default()
        };
        for path in [
            "/api/live/status",
            "/api/live/config",
            "/api/media/capabilities",
            "/api/live/preview/horizontal?workspace=test",
            "/api/live/source/1?workspace=test",
        ] {
            assert_eq!(
                server_url(&first, path).unwrap(),
                format!("https://first.example:8443/acheflow{path}")
            );
            assert_eq!(
                server_url(&second, path).unwrap(),
                format!("http://[::1]:21296{path}")
            );
        }
    }

    #[test]
    fn server_hosted_ui_stays_on_its_own_server_even_for_imported_workspaces() {
        let workspace = Workspace {
            server_url: "https://another.example".into(),
            ..Workspace::default()
        };
        for path in [
            "/api/live/status",
            "/api/live/config",
            "/api/media/capabilities",
            "/api/live/source/1",
        ] {
            assert_eq!(
                resolve_server_url(&workspace, path, Some("https://local.example:21295")).unwrap(),
                format!("https://local.example:21295{path}")
            );
        }
        assert_eq!(
            resolve_server_url(&workspace, "/api/live/status", None).unwrap(),
            "https://another.example/api/live/status"
        );
    }
}
