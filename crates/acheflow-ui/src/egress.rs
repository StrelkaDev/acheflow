use crate::{
    localization::{tr, tr_text, trf},
    project::Workspace,
    server_access,
    server_settings::ActionButton,
};
use acheflow_media_api::access::Permission;
use dioxus_native::prelude::*;

#[component]
pub(crate) fn Settings(project: Signal<Workspace>) -> Element {
    if !server_access::allows(Permission::ServerConfigure) {
        return rsx! {};
    }
    let identity = server_access::identity();
    if let Ok(endpoint) = crate::media::server_url(&project.read(), "/api/server/settings/egress") {
        rsx! {LimitEditor {key:"{endpoint}:{identity:?}", endpoint}}
    } else {
        rsx! {}
    }
}

#[component]
fn LimitEditor(endpoint: String) -> Element {
    let mut limit = use_signal(|| None::<u32>);
    let mut draft = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let live = try_consume_context::<crate::live_client::LiveClient>();
    let load_endpoint = endpoint.clone();
    use_future(move || {
        let endpoint = load_endpoint.clone();
        async move {
            match server_access::get::<u32>(&endpoint).await {
                Ok(value) => {
                    limit.set(Some(value));
                    draft.set(value.to_string());
                }
                Err(message) => error.set(message),
            }
        }
    });
    let candidate = draft.read().parse::<u32>().ok();
    rsx! {
        div {class:"padded",
            label {class:"field",
                span {{tr("Server upload limit (kbps)")}}
                input {r#type:"text",inputmode:"numeric",maxlength:10,value:draft(),disabled:limit.read().is_none() || saving(),
                    oninput:move |event| draft.set(event.value())}
            }
            p {class:"form-help",{tr("Used by Live and Relay. Enter 0 to disable the limit.")}}
            ActionButton {
                disabled:saving() || candidate.is_none() || limit.read().is_none() || candidate==limit(),
                onclick:move |_|{
                    let Some(kbps) = candidate else {return;};
                    let endpoint = endpoint.clone();
                    saving.set(true);
                    error.set(String::new());
                    spawn(async move {
                        let result = async {
                            let response = server_access::request(reqwest::Method::PUT, &endpoint)?
                                .json(&kbps)
                                .timeout(std::time::Duration::from_secs(8))
                                .send().await.map_err(|_| "Cannot reach the server.")?;
                            server_access::decode::<u32>(response).await
                        }.await;
                        match result {
                            Ok(value) => {
                                limit.set(Some(value));
                                draft.set(value.to_string());
                                if let Some(mut live) = live {
                                    *live.status_refresh.write() += 1;
                                }
                            }
                            Err(message) => error.set(message),
                        }
                        saving.set(false);
                    });
                },
                {tr("Save upload limit")}
            }
            if !error.read().is_empty() {
                p {role:"alert",class:"field-error",{tr_text(error.read().as_str())}}
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Estimate {
    pub known_kbps: u64,
    pub unknown_outputs: usize,
}

impl Estimate {
    pub(crate) fn from_outputs(outputs: impl IntoIterator<Item = Option<u32>>) -> Self {
        let mut estimate = Self::default();
        for output in outputs {
            if let Some(kbps) = output {
                estimate.known_kbps += u64::from(kbps);
            } else {
                estimate.unknown_outputs += 1;
            }
        }
        estimate
    }

    fn with_overhead(self) -> u64 {
        // Allow for container and transport overhead when estimating link use.
        (self.known_kbps * 105).div_ceil(100)
    }
}

#[component]
pub(crate) fn Budget(estimate: Estimate, limit: Option<u32>) -> Element {
    let minimum = estimate.with_overhead();
    let exceeds = limit.is_some_and(|limit| minimum > u64::from(limit));
    rsx! {
        div {class:"egress-budget",role:"status",
            if let Some(limit) = limit.filter(|_| estimate.unknown_outputs == 0) {
                p {class:if exceeds {"field-error"} else {"form-help"},
                    {if exceeds {trf("Estimated total upload is {0} kbps and exceeds the server limit of {1} kbps.", &[&minimum, &limit])}
                        else {trf("Estimated total upload is {0} of {1} kbps.", &[&minimum, &limit])}}
                }
            } else if let Some(limit) = limit.filter(|_| estimate.known_kbps > 0) {
                p {class:if exceeds {"field-error"} else {"form-help"},
                    {if exceeds {trf("Known outputs already exceed the server limit of {0} kbps.", &[&limit])}
                        else {trf("Known outputs use about {0} of {1} kbps.", &[&minimum, &limit])}}
                }
            } else if estimate.known_kbps > 0 {
                p {class:"form-help",{trf("Estimated upload for known outputs is {0} kbps.", &[&minimum])}}
            }
            if estimate.known_kbps > 0 {
                p {class:"form-help",{trf("Known streams: {0} kbps + 5% for container and transport.", &[&estimate.known_kbps])}}
            }
            if estimate.unknown_outputs > 0 {
                p {class:"form-help",{trf("The total upload is unknown for {0} stream-copy outputs without a source bitrate.", &[&estimate.unknown_outputs])}}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_multiple_outputs_and_tracks_unknown_bitrate_separately() {
        assert_eq!(
            Estimate::from_outputs([Some(12_000)]).with_overhead(),
            12_600
        );
        let estimate = Estimate::from_outputs([Some(6_160), Some(4_628), None, Some(4_628)]);
        assert_eq!(estimate.known_kbps, 15_416);
        assert_eq!(estimate.unknown_outputs, 1);
        assert_eq!(estimate.with_overhead(), 16_187);
    }
}
