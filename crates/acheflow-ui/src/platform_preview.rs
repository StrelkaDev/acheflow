use crate::localization::tr;
use acheflow_extension_api::integration::player_url;
use dioxus_native::prelude::*;

#[component]
pub(crate) fn PreviewSource(
    mut options: Vec<(String, String)>,
    local_value: String,
    onlocal: EventHandler<String>,
    children: Element,
) -> Element {
    let mut selected = use_signal(String::new);
    let mut player = None;

    if let Some(client) = try_consume_context::<crate::control_client::ControlClient>()
        && client.connection.read().is_none()
        && crate::server_access::section_allowed(&[
            acheflow_media_api::access::Permission::StudioView,
        ])
        && let Some(state) = client.state.read().as_ref().filter(|state| {
            state.workspace_id.as_deref() == Some(client.project.read().id.as_str())
        })
    {
        for channel in &state.channels {
            let Some(url) = channel.player_url.as_deref().and_then(player_url) else {
                continue;
            };
            let key = format!("platform:{}", channel.key());
            if key == *selected.read() {
                player = Some((url.to_string(), channel.label.clone()));
            }
            options.push((key, channel.label.clone()));
        }
    }

    // Reset the selection when a guest withdraws the player.
    let available = player.is_some() || selected.read().is_empty();
    use_effect(use_reactive((&available,), move |(available,)| {
        if !available {
            selected.set(String::new());
        }
    }));
    rsx! {
        if options.len() > 1 {
            div {class:"padded preview-source-picker",
                crate::extension_panel::KeyedPanelSelect {
                    label:tr("Preview source"),
                    value:if player.is_some() {selected()} else {local_value},
                    options,
                    onselect:move |key:String| {
                        if key.starts_with("platform:") {
                            selected.set(key);
                        } else {
                            selected.set(String::new());
                            onlocal.call(key);
                        }
                    },
                }
            }
        }
        if let Some((url, label)) = player {
            PlatformPlayer {key:"{url}",url,label}
        } else {
            {children}
        }
    }
}

#[component]
fn PlatformPlayer(url: String, label: String) -> Element {
    #[cfg(any(target_arch = "wasm32", target_os = "macos"))]
    let mut handle = use_signal(|| None::<dioxus_native::NodeHandle>);
    #[cfg(any(target_arch = "wasm32", target_os = "macos"))]
    let player_url = url.clone();
    #[cfg(target_arch = "wasm32")]
    let player_label = label.clone();
    #[cfg(target_arch = "wasm32")]
    use_resource(move || {
        let handle = handle();
        let url = player_url.clone();
        let label = player_label.clone();
        async move {
            if let Some(handle) = handle {
                browser::render(handle, &url, &label).await;
            }
        }
    });
    #[cfg(target_os = "macos")]
    use_resource(move || {
        let handle = handle();
        let url = player_url.clone();
        async move {
            if let Some(handle) = handle {
                mac::render(handle, &url).await;
            }
        }
    });
    #[cfg(any(target_arch = "wasm32", target_os = "macos"))]
    let frame = rsx! {
        div {class:"platform-preview-frame", "aria-label":label,
            onmounted:move |event| handle.set(event.data().downcast::<dioxus_native::NodeHandle>().cloned()),
        }
    };
    #[cfg(not(any(target_arch = "wasm32", target_os = "macos")))]
    let frame = rsx! {p {"{label}"}};
    rsx! {
        div {class:"platform-preview",
            {frame}
            a {href:url, target:"_blank", rel:"noopener noreferrer",{tr("Open player in browser")}}
        }
    }
}

// The wrapper pins frame navigation to the validated provider origin. It has no
// scripts or integration with Acheflow's client state.
#[cfg(any(target_arch = "wasm32", target_os = "macos"))]
fn player_document(url: &str) -> Option<String> {
    let url = player_url(url)?;
    let origin = url.origin().ascii_serialization();
    let escaped = url
        .as_str()
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    Some(format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; frame-src {origin}; style-src 'unsafe-inline'\"><meta name=\"viewport\" content=\"width=device-width\"><style>body{{margin:0;background:#090e16}}iframe{{position:fixed;inset:0;width:100%;height:100%;border:0}}</style><iframe src=\"{escaped}\" sandbox=\"allow-scripts allow-same-origin allow-presentation\" referrerpolicy=\"strict-origin-when-cross-origin\" allowfullscreen></iframe>"
    ))
}

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_os = "macos")]
mod mac;
