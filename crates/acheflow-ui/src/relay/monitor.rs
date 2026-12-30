#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod desktop;

use crate::{
    interaction::ChatPanel,
    localization::{tr, tr_text},
    project::Workspace,
    server_access,
    video_preview::use_playback,
};
use acheflow_media_api::{access::Permission, relay::RelayPreviewSource};
use dioxus_native::prelude::*;
use futures_util::StreamExt;
use web_time::Duration;

#[component]
pub(crate) fn Monitor(project: Signal<Workspace>, #[props(default)] hide_chat: bool) -> Element {
    let endpoint =
        use_memo(move || crate::media::server_url(&project.read(), "/api/relay/preview"));
    let identity = server_access::identity();
    let key = format!("{:?}:{identity:?}", endpoint());
    match endpoint() {
        Ok(endpoint) => rsx! {MonitorSources {key:"{key}", endpoint, hide_chat}},
        Err(error) => rsx! {p {role:"alert",{tr_text(&error)}}},
    }
}

#[component]
pub(crate) fn MonitorSources(
    endpoint: String,
    hide_chat: bool,
    workspace_id: Option<String>,
) -> Element {
    let mut routes = use_signal(Vec::<RelayPreviewSource>::new);
    let mut error = use_signal(String::new);
    let mut selected = use_signal(|| None::<RelayPreviewSource>);
    let mut reduced = use_signal(|| false);
    let source_endpoint = endpoint.clone();
    let source_workspace = workspace_id.clone();
    use_future(move || {
        let endpoint = source_endpoint.clone();
        let workspace_id = source_workspace.clone();
        async move {
            loop {
                match sources(&endpoint, workspace_id.as_deref()).await {
                    Ok(found) => {
                        let current = *selected.peek();
                        let next = current
                            .filter(|value| found.contains(value))
                            .or_else(|| found.first().copied());
                        if current != next {
                            selected.set(next);
                        }
                        if *routes.peek() != found {
                            routes.set(found);
                        }
                        if !error.peek().is_empty() {
                            error.set(String::new());
                        }
                    }
                    Err(message) if *error.peek() != message => {
                        selected.set(None);
                        routes.set(Vec::new());
                        error.set(message);
                    }
                    Err(_) => {}
                }
                crate::scene_preview::pause(1000).await;
            }
        }
    });
    let selection = selected();
    let mut options = routes
        .read()
        .iter()
        .copied()
        .map(|source| (source_key(source), source_label(source)))
        .collect::<Vec<_>>();
    if options.is_empty() {
        options.push((String::new(), tr("Relay input").to_owned()));
    }
    rsx! {
        div {class:if hide_chat {"relay-monitor single-preview"} else {"relay-monitor"},
            section {class:"panel relay-monitor-preview",
                div {class:"panel-heading",h2 {{tr("Preview")}}}
                div {class:"padded",
                    crate::platform_preview::PreviewSource {
                    options, local_value:selection.map(source_key).unwrap_or_default(),
                    onlocal:move |key:String| {
                        selected.set(routes.peek().iter().copied().find(|source|source_key(*source)==key));
                    },
                    button {r#type:"button",class:"relay-transcode-toggle",role:"checkbox",
                        disabled:selection.is_none(),"aria-checked":reduced().to_string(),
                        onclick:move |_|reduced.toggle(),
                        onkeydown:move |event| {
                            if selection.is_some() && !event.is_auto_repeating()
                                && (event.key()==Key::Named(NamedKey::Enter) || event.key()==Key::Character(" ".into()))
                            {
                                event.prevent_default();
                                reduced.toggle();
                            }
                        },
                        span {class:"relay-checkbox","aria-hidden":"true",if reduced() {"✓"}}
                        {tr("Reduce preview quality")}
                    }
                    if !error.read().is_empty() {
                        p {role:"alert",{tr_text(error.read().as_str())}}
                    } else if let Some(source) = selection {
                        {let url = format!("{endpoint}/{}", source_key(source));
                        rsx! {PlaybackView {key:"{url}:{reduced()}", url, reduced:reduced(), workspace_id:workspace_id.clone()}}}
                    } else {
                        p {role:"status",{tr("No active Relay inputs.")}}
                    }
                    }
                }
            }
            if !hide_chat && server_access::section_allowed(&[Permission::ChatRead, Permission::ChatSend]) {
                ChatPanel {}
            }
        }
    }
}

fn source_key(source: RelayPreviewSource) -> String {
    format!("{}/{}", source.input.path(), source.port)
}

fn source_label(source: RelayPreviewSource) -> String {
    format!(
        "{} · {}",
        source.input.path().to_ascii_uppercase(),
        source.port
    )
}

async fn sources(
    endpoint: &str,
    workspace_id: Option<&str>,
) -> Result<Vec<RelayPreviewSource>, String> {
    let response = server_access::request(reqwest::Method::GET, endpoint)?;
    let response = if let Some(id) = workspace_id {
        response.query(&[("workspace", id)])
    } else {
        response
    };
    let response = response
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| "Cannot reach the relay server.")?;
    if !response.status().is_success() {
        return Err("Relay preview is unavailable.".into());
    }
    response
        .json()
        .await
        .map_err(|_| "Invalid relay response.".into())
}

#[component]
fn PlaybackView(url: String, reduced: bool, workspace_id: Option<String>) -> Element {
    let (playback, surface) = use_playback();
    #[cfg(not(target_arch = "wasm32"))]
    let ffmpeg_path = try_consume_context::<Signal<crate::workspaces::Catalog>>()
        .and_then(|catalog| catalog.read().server_preferences().ffmpeg_path);
    let mut notice = use_signal(|| Some("Waiting for preview…"));
    let mut fallback = use_signal(|| false);
    use_future(move || {
        let url = url.clone();
        let workspace_id = workspace_id.clone();
        let mut playback = playback.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let ffmpeg_path = ffmpeg_path.clone();
        async move {
            let mut last = None;
            let mut displayed = web_time::Instant::now();
            loop {
                match fragment(&url, last, reduced, workspace_id.as_deref()).await {
                    Ok(Some(clip)) => {
                        last = Some(clip.id);
                        fallback.set(clip.original_fallback);
                        #[cfg(target_arch = "wasm32")]
                        let result = browser::play(clip.bytes, &mut playback, &mut notice).await;
                        #[cfg(not(target_arch = "wasm32"))]
                        let result = desktop::play(
                            clip.bytes,
                            ffmpeg_path.as_deref(),
                            &mut playback,
                            &mut notice,
                        )
                        .await;
                        if let Err(message) = result {
                            playback.clear();
                            fallback.set(false);
                            notice.set(Some(message));
                            crate::scene_preview::pause(500).await;
                        }
                        displayed = web_time::Instant::now();
                    }
                    Ok(None) => {
                        if displayed.elapsed() >= Duration::from_secs(3) && notice.peek().is_none()
                        {
                            playback.clear();
                            notice.set(Some("Waiting for preview…"));
                        }
                        crate::scene_preview::pause(250).await;
                    }
                    Err(message) => {
                        playback.clear();
                        fallback.set(false);
                        if *notice.peek() != Some(message) {
                            notice.set(Some(message));
                        }
                        crate::scene_preview::pause(1000).await;
                    }
                }
            }
        }
    });
    rsx! {
        if fallback() && notice().is_none() {
            p {class:"form-help",role:"status",{tr("Reduced quality unavailable. Playing the original stream.")}}
        }
        div {class:"video-preview-wrapper relay-preview-surface",
            {surface}
            if let Some(message) = notice() {
                p {class:"video-preview-message",role:"status",{tr(message)}}
            }
        }
    }
}

struct Clip {
    id: u64,
    bytes: Vec<u8>,
    original_fallback: bool,
}

async fn fragment(
    url: &str,
    after: Option<u64>,
    reduced: bool,
    workspace_id: Option<&str>,
) -> Result<Option<Clip>, &'static str> {
    const LIMIT: usize = 64 * 1024 * 1024;
    let mut query = vec![("reduced", reduced.to_string())];
    if let Some(after) = after {
        query.push(("after", after.to_string()));
    }
    if let Some(id) = workspace_id {
        query.push(("workspace", id.to_owned()));
    }
    let response = server_access::request(reqwest::Method::GET, url)
        .map_err(|_| "Access to this preview was denied.")?
        .query(&query)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| "Preview unavailable because the connection is too slow.")?;
    match response.status() {
        reqwest::StatusCode::NO_CONTENT => return Ok(None),
        reqwest::StatusCode::TOO_MANY_REQUESTS => {
            return Err("Preview paused to prioritize Relay outputs.");
        }
        reqwest::StatusCode::SERVICE_UNAVAILABLE => {
            return Err("Preview unavailable because server load is high.");
        }
        reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::UNAUTHORIZED => {
            return Err("Access to this preview was denied.");
        }
        status if !status.is_success() => return Err("Relay preview is unavailable."),
        _ => {}
    }
    let id = response
        .headers()
        .get("x-acheflow-segment")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .ok_or("Invalid relay response.")?;
    let original_fallback = response
        .headers()
        .get("x-acheflow-preview-quality")
        .is_some_and(|value| value == "original-fallback");
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(part) = stream.next().await {
        let part = part.map_err(|_| "Preview unavailable because the connection is too slow.")?;
        if bytes.len() + part.len() > LIMIT {
            return Err("Relay preview is unavailable.");
        }
        bytes.extend_from_slice(&part);
    }
    Ok(Some(Clip {
        id,
        bytes,
        original_fallback,
    }))
}
