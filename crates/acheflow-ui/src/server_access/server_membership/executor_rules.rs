use super::{decode, get, request};
use crate::{
    extension_panel::KeyedPanelSelect,
    localization::{tr, tr_text},
    server_settings::ActionButton,
};
use acheflow_extension_api::client_execution::{Capability, CapabilityGrant};
use acheflow_media_api::server_workspace::{SavedExecutorRules, SharedExecutorRules};
use dioxus_native::prelude::*;
use std::time::Duration;

const CAPABILITIES: [(Capability, &str); 6] = [
    (Capability::ChatRead, "Read chat"),
    (Capability::ChatSend, "Send chat"),
    (Capability::AudienceRead, "Read audience"),
    (Capability::ChatDelete, "Delete chat messages"),
    (Capability::UserTimeout, "Timeout chat users"),
    (Capability::InteractionTrigger, "Trigger interaction"),
];

#[component]
pub(super) fn ExecutorRulesPanel(
    endpoint: String,
    editable: bool,
    onchanged: Callback<()>,
) -> Element {
    let mut expanded = use_signal(|| false);
    rsx! {
        div {class:"access-device-row",
            div {class:"access-device-copy",
                ActionButton {expanded:Some(expanded()), onclick:move |_|expanded.toggle(), {tr("Shared executor rules")}}
                if expanded() {
                    RulesEditor {key:"{editable}", endpoint, editable, onchanged}
                }
            }
        }
    }
}

#[component]
fn RulesEditor(endpoint: String, editable: bool, onchanged: Callback<()>) -> Element {
    let mut saved = use_signal(|| None::<SavedExecutorRules>);
    let mut enabled = use_signal(|| false);
    let mut rows = use_signal(Vec::<CapabilityGrant>::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut success = use_signal(|| false);
    let url = endpoint.clone();
    use_resource(move || {
        let url = url.clone();
        async move {
            loop {
                match get::<SavedExecutorRules>(&url).await {
                    Ok(snapshot) => {
                        if editable {
                            enabled.set(!snapshot.rules.is_local());
                            rows.set(snapshot.rules.grants().unwrap_or_default().to_vec());
                        }
                        if saved.peek().as_ref() != Some(&snapshot) {
                            saved.set(Some(snapshot));
                        }
                        if error.peek().is_some() {
                            error.set(None);
                        }
                    }
                    Err(message) => error.set(Some(message)),
                }
                if editable {
                    break;
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });
    let current = saved();
    let mode = if enabled() { "restricted" } else { "local" };
    let rules = if enabled() {
        SharedExecutorRules::Restricted { grants: rows() }
    } else {
        SharedExecutorRules::Local
    };
    let valid = rules.validate().is_ok();
    let changed = current
        .as_ref()
        .is_some_and(|current| current.rules != rules);
    let mut save = move || {
        let Some(mut update) = saved() else {
            return;
        };
        if !editable || busy() || !valid || !changed {
            return;
        }
        update.rules = rules.clone();
        busy.set(true);
        success.set(false);
        error.set(None);
        let url = endpoint.clone();
        spawn(async move {
            let result = async {
                let response = request(reqwest::Method::PUT, &url)?
                    .json(&update)
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await
                    .map_err(|_| "Cannot reach the server.")?;
                decode::<SavedExecutorRules>(response).await
            }
            .await;
            busy.set(false);
            match result {
                Ok(snapshot) => {
                    saved.set(Some(snapshot));
                    success.set(true);
                    onchanged.call(());
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    rsx! {
        if let Some(current) = current {
            if editable {
                KeyedPanelSelect {
                    label:tr("Executor policy").to_owned(),
                    value:mode.to_owned(),
                    options:vec![
                        ("local".into(), tr("Local permissions").into()),
                        ("restricted".into(), tr("Only listed accounts and channels").into()),
                    ],
                    onselect:move |value:String| {
                        if !busy() {
                            enabled.set(value == "restricted");
                            success.set(false);
                        }
                    },
                }
                if enabled() {
                    p {class:"form-help", {tr("Each entry limits the capabilities of registered executors. Local authorization still applies.")}}
                    if rows.read().is_empty() {
                        p {class:"form-help", {tr("No account is allowed to run as a registered executor.")}}
                    }
                    for index in 0..rows.read().len() {
                        RuleFields {
                            key:"{index}", rows, index, busy:busy(),
                        }
                    }
                    ActionButton {disabled:busy() || rows.read().len() >= 64, onclick:move |_| {
                        rows.write().push(CapabilityGrant {
                            provider:String::new(),
                            account_id:String::new(),
                            channel_id:String::new(),
                            capabilities:Default::default(),
                        });
                        success.set(false);
                    }, {tr("Add account and channel rule")}}
                    if !valid {
                        p {class:"form-help", {tr("Enter unique provider, account and channel IDs.")}}
                    }
                }
                ActionButton {disabled:busy() || !valid || !changed, onclick:move |_|save(), {tr("Save shared rules")}}
                if success() && !changed {
                    p {class:"form-help", role:"status", {tr("Shared executor rules saved")}}
                }
            } else {
                RulesSummary {rules:current.rules}
            }
        } else if error.read().is_none() {
            p {role:"status", {tr("Loading shared rules…")}}
        }
        if let Some(message) = error() {
            p {class:"access-error", role:"alert", {tr_text(message)}}
        }
    }
}

#[component]
fn RuleFields(mut rows: Signal<Vec<CapabilityGrant>>, index: usize, busy: bool) -> Element {
    let row = rows.read()[index].clone();
    rsx! {
        fieldset {class:"access-device-copy",
            legend {{tr("Account and channel rule")}}
            label {class:"field",
                span {{tr("Provider ID")}}
                input {value:row.provider, maxlength:64, disabled:busy, oninput:move |event|rows.write()[index].provider = event.value()}
            }
            label {class:"field",
                span {{tr("Account ID")}}
                input {value:row.account_id, maxlength:128, disabled:busy, oninput:move |event|rows.write()[index].account_id = event.value()}
            }
            label {class:"field",
                span {{tr("Channel ID")}}
                input {value:row.channel_id, maxlength:128, disabled:busy, oninput:move |event|rows.write()[index].channel_id = event.value()}
            }
            div {class:"row",
                for (capability, label) in CAPABILITIES {
                    ActionButton {class:if row.capabilities.contains(&capability) {"selected"} else {""},
                        pressed:Some(row.capabilities.contains(&capability)), disabled:busy, onclick:move |_| {
                        let mut rules = rows.write();
                        let selected = &mut rules[index].capabilities;
                        if !selected.remove(&capability) {
                            selected.insert(capability);
                        }
                    }, {tr(label)}}
                }
            }
            ActionButton {disabled:busy, onclick:move |_| { rows.write().remove(index); }, {tr("Remove rule")}}
        }
    }
}

#[component]
pub(super) fn RulesSummary(rules: SharedExecutorRules) -> Element {
    rsx! {
        if let Some(grants) = rules.grants() {
            if grants.is_empty() {
                p {class:"form-help", {tr("No account is allowed to run as a registered executor.")}}
            }
            ul {
                for grant in grants {
                    li {key:"{grant.provider}:{grant.account_id}:{grant.channel_id}",
                        strong {"{grant.provider} · {grant.account_id} · {grant.channel_id}"}
                        p {
                            if grant.capabilities.is_empty() {
                                {tr("Access revoked")}
                            } else {
                                {CAPABILITIES.into_iter().filter(|(capability, _)| grant.capabilities.contains(capability))
                                    .map(|(_, label)| tr(label)).collect::<Vec<_>>().join(", ")}
                            }
                        }
                    }
                }
            }
        } else {
            p {class:"form-help", {tr("Use local executor permissions.")}}
        }
    }
}
