use super::{ActionButton, decode, request};
use crate::localization::{tr, tr_text};
use acheflow_media_api::server_membership::SetServerAnchor;
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn AnchorSettings(
    endpoint: Option<String>,
    saved: Option<String>,
    onchanged: Callback<()>,
) -> Element {
    let mut enabled = use_signal(|| saved.is_some());
    let mut address = use_signal(|| saved.clone().unwrap_or_default());
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let Some(endpoint) = endpoint else {
        return rsx! {
            if let Some(url) = saved {
                span {class:"badge",{tr("Anchor server")}}
                p {"{url}"}
            }
        };
    };
    let changed = if enabled() {
        let normalized =
            acheflow_media_api::workspace::normalize_server_url(address.read().as_str()).ok();
        saved
            .as_ref()
            .is_none_or(|saved| normalized.as_ref() != Some(saved))
    } else {
        saved.is_some()
    };
    rsx! {
        div {class:"access-anchor",
            ActionButton {
                class:"access-anchor-toggle",
                pressed:enabled(),
                disabled:busy(),
                onclick:move |_|enabled.toggle(),
                span {class:"access-check", "aria-hidden":"true", if enabled() {"✓"}}
                span {{tr("Anchor server")}}
            }
            if enabled() || changed {
                form {class:"access-anchor-form",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if busy() || !changed { return; }
                        let endpoint = endpoint.clone();
                        let change = if enabled() {
                            SetServerAnchor::Enabled {url:address.read().trim().to_owned()}
                        } else {
                            SetServerAnchor::Disabled
                        };
                        busy.set(true);
                        error.set(String::new());
                        spawn(async move {
                            let result = async {
                                let response = request(reqwest::Method::PUT, &endpoint)?
                                    .timeout(Duration::from_secs(5))
                                    .json(&change)
                                    .send().await.map_err(|_| "Cannot reach the server.".to_owned())?;
                                if !response.status().is_success() {
                                    decode::<()>(response).await?;
                                }
                                Ok::<_, String>(())
                            }.await;
                            busy.set(false);
                            match result {
                                Ok(()) => onchanged.call(()),
                                Err(message) => error.set(message),
                            }
                        });
                    },
                    if enabled() {
                        label {class:"field",
                            span {{tr("Stable server address")}}
                            input {r#type:"url",required:true,maxlength:512,value:address(),disabled:busy(),
                                oninput:move |event| address.set(event.value())}
                        }
                    }
                    if changed {
                        button {r#type:"submit",disabled:busy() || (enabled() && address.read().trim().is_empty()),
                            {tr("Save anchor setting")}
                        }
                    }
                }
            }
            if !error.read().is_empty() {
                p {class:"access-error",role:"alert",{tr_text(error.read().as_str())}}
            }
        }
    }
}
