use super::request;
use crate::{
    extension_panel::KeyedPanelSelect,
    localization::{tr, tr_text, trf},
    server_access::decode,
    server_settings::ActionButton,
};
use acheflow_media_api::server_workspace::{
    ProjectCopyRequest, ProjectSourceBinding, ProjectSourceBindingPlan, ProjectSourceType,
};
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn BindingEditor(
    endpoint: String,
    target: ProjectCopyRequest,
    busy: bool,
    onapply: Callback<Vec<ProjectSourceBinding>>,
) -> Element {
    let mut plan = use_signal(|| None::<Vec<ProjectSourceBindingPlan>>);
    let mut selected = use_signal(Vec::<ProjectSourceBinding>::new);
    let mut error = use_signal(|| None::<String>);
    let query = target.clone();
    let plan_url = format!("{endpoint}/project-copies/bindings");
    use_resource(move || {
        let query = query.clone();
        let url = plan_url.clone();
        async move {
            let result = async {
                let response = request(reqwest::Method::GET, &url)?
                    .query(&query)
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                decode::<Vec<ProjectSourceBindingPlan>>(response).await
            }
            .await;
            match result {
                Ok(items) => {
                    selected.set(
                        items
                            .iter()
                            .map(|item| ProjectSourceBinding {
                                source_id: item.source.id,
                                local_source_id: item.selected,
                            })
                            .collect(),
                    );
                    plan.set(Some(items));
                }
                Err(message) => error.set(Some(message)),
            }
        }
    });
    let items = plan();
    let choices = selected();
    let ready = items.as_ref().is_some_and(|items| {
        items
            .iter()
            .zip(&choices)
            .all(|(item, choice)| !item.required || choice.local_source_id.is_some())
    });
    rsx! {
        div {class:"access-device-copy",
            if let Some(items) = items {
                for (index, item) in items.into_iter().enumerate() {
                    {
                        let kind = match item.kind {
                            ProjectSourceType::Rtmp => "RTMP",
                            ProjectSourceType::Srt => "SRT",
                            ProjectSourceType::Camera => tr("Camera"),
                            ProjectSourceType::Microphone => tr("Microphone"),
                            ProjectSourceType::ApplicationAudio => tr("Application audio"),
                            ProjectSourceType::AudioIndicator => tr("Audio indicator"),
                            ProjectSourceType::Arcade => "Acheflow Arcade",
                            ProjectSourceType::StaticImage => tr("Static Image"),
                            ProjectSourceType::Chat => tr("Chat"),
                            ProjectSourceType::Extension => tr("Extension source"),
                        };
                        let current = choices[index].local_source_id;
                        let mut options = vec![("unbound".into(), tr(if item.required {"Choose a local source"} else {"Use shared chat appearance"}).into())];
                        let mut unavailable = Vec::new();
                        for choice in &item.choices {
                            let key = choice.id.to_string();
                            if choices.iter().enumerate().any(|(i, binding)| i != index && binding.local_source_id == Some(choice.id)) {
                                unavailable.push(key.clone());
                            }
                            let name = if item.choices.iter().any(|other| other.id != choice.id && other.name == choice.name) {
                                trf("{0} · source {1}", &[&choice.name, &choice.id])
                            } else {
                                choice.name.clone()
                            };
                            options.push((key, name));
                        }
                        rsx! {
                            div {key:"{item.source.id}",
                                KeyedPanelSelect {
                                    label:format!("{} · {kind}", item.source.name),
                                    value:current.map_or_else(|| "unbound".into(), |id| id.to_string()),
                                    options,
                                    disabled_options:unavailable,
                                    onselect:move |value:String| {
                                        if !busy {
                                            selected.write()[index].local_source_id = value.parse().ok();
                                        }
                                    },
                                }
                                if item.required && item.choices.is_empty() {
                                    p {class:"form-help", {tr("Add a compatible local source in Studio and save the workspace.")}}
                                }
                            }
                        }
                    }
                }
                ActionButton {disabled:busy || !ready, onclick:move |_|onapply.call(selected()), {tr("Apply saved copy")}}
            } else if error.read().is_none() {
                p {role:"status", {tr("Loading local bindings…")}}
            }
            if let Some(message) = error() {
                p {class:"access-error", role:"alert", {tr_text(message)}}
            }
        }
    }
}
