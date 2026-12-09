use super::{KeyedPanelSelect, decode, request};
use crate::{
    localization::{tr, tr_text, trf},
    server_settings::ActionButton,
};
use acheflow_media_api::server_membership::{
    DirectoryHandoffStatus, ServerRoster, TransferDirectory,
};
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn DirectoryTransfer(
    endpoint: String,
    roster: ServerRoster,
    onchanged: Callback<()>,
) -> Element {
    let options = roster
        .members
        .iter()
        .filter(|member| roster.anchors.contains_key(&member.id))
        .map(|member| (member.id.clone(), member.name.clone()))
        .collect::<Vec<_>>();
    let mut selected = use_signal(|| {
        options
            .first()
            .map(|(id, _)| id.clone())
            .unwrap_or_default()
    });
    let mut confirm = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let Some((id, name)) = options.iter().find(|(id, _)| *id == selected()) else {
        return VNode::empty();
    };
    let successor_id = id.clone();
    let label = trf("Transfer network coordination to {0}?", &[name]);
    rsx! {
        details {
            summary {{tr("Transfer network coordination")}}
            KeyedPanelSelect {
                label:tr("New network coordinator"),value:successor_id.clone(),options,
                onselect:move |id:String| {
                    if !busy() {
                        selected.set(id);
                        confirm.set(false);
                        error.set(String::new());
                    }
                },
            }
            if confirm() {
                p {role:"status","{label}"}
                p {class:"form-help",{tr("Keep this coordinator reachable until the other servers reconnect.")}}
                ActionButton {class:"primary",disabled:busy(),onclick:move |_| {
                    if busy() { return; }
                    let endpoint = endpoint.clone();
                    let change = TransferDirectory {successor_id:successor_id.clone(),expected_revision:roster.revision};
                    busy.set(true);
                    error.set(String::new());
                    spawn(async move {
                        let result = async {
                            let response = request(reqwest::Method::POST, &endpoint)?
                                .timeout(Duration::from_secs(8))
                                .json(&change)
                                .send().await.map_err(|_| "Cannot reach the server.".to_owned())?;
                            decode::<DirectoryHandoffStatus>(response).await
                        }.await;
                        busy.set(false);
                        match result {
                            Ok(_) => {
                                confirm.set(false);
                                onchanged.call(());
                            }
                            Err(message) => error.set(message),
                        }
                    });
                }, {tr("Confirm transfer")}}
                ActionButton {disabled:busy(),onclick:move |_|confirm.set(false),{tr("Cancel")}}
            } else {
                ActionButton {onclick:move |_|confirm.set(true),{tr("Review transfer")}}
            }
            if !error.read().is_empty() {
                p {class:"access-error",role:"alert",{tr_text(error.read().as_str())}}
            }
        }
    }
}
