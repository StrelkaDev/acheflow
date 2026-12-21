use crate::{
    localization::{tr, tr_text},
    project::Workspace,
    server_settings::ActionButton,
};
use acheflow_media_api::{
    project_events::{EventKind, TEAM_CHAT_TEXT_LIMIT, TeamChatSend},
    workspace::new_token,
};
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn TeamChat(project: Signal<Workspace>, can_read: bool, can_send: bool) -> Element {
    let mut draft = use_signal(String::new);
    let mut pending = use_signal(|| None::<(String, String)>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<&'static str>);
    let mut revision = use_signal(|| 0u64);
    let coordinator_available = use_signal(|| false);
    let mut coordinator_history = use_signal(|| false);
    let submit = move |_| {
        if busy() || !can_send {
            return;
        }
        let text = draft.read().trim().to_owned();
        if text.is_empty() || text.len() > TEAM_CHAT_TEXT_LIMIT {
            return;
        }
        let id = pending()
            .filter(|(_, submitted)| submitted == &text)
            .map(|(id, _)| id)
            .unwrap_or_else(new_token);
        pending.set(Some((id.clone(), text.clone())));
        error.set(None);
        notice.set(None);
        busy.set(true);
        let workspace = project.read();
        let endpoint = crate::moderation::server_url(&workspace, "/api/project-team-chat");
        let request = TeamChatSend {
            workspace_id: workspace.id.clone(),
            id,
            text,
        };
        spawn(async move {
            let result = async {
                crate::moderation::recheck().await?;
                let response = crate::server_access::request(reqwest::Method::POST, &endpoint?)?
                    .timeout(Duration::from_secs(5))
                    .json(&request)
                    .send()
                    .await
                    .map_err(|_| "Team chat delivery is unavailable. Try again.")?;
                let queued = response.status() == reqwest::StatusCode::ACCEPTED;
                crate::server_access::decode::<()>(response).await?;
                Ok::<_, String>(queued)
            }
            .await;
            busy.set(false);
            match result {
                Ok(queued) => {
                    draft.set(String::new());
                    pending.set(None);
                    notice.set(Some(if queued {
                        "Message queued for delivery"
                    } else {
                        "Message sent"
                    }));
                    *revision.write() += 1;
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    let text = draft();
    let too_long = text.trim().len() > TEAM_CHAT_TEXT_LIMIT;
    rsx! {
        if can_send {
            div {class:"team-chat-compose",
                label {class:"field",
                    span {{tr("Team message")}}
                    textarea {rows:3, disabled:busy(), value:text.clone(),
                        oninput:move |event| {
                            draft.set(event.value());
                            error.set(None);
                            notice.set(None);
                        },
                    }
                }
                if too_long {
                    p {class:"field-error", role:"alert", {tr("Team messages are limited to 2,000 bytes.")}}
                }
                if let Some(message) = error() {
                    p {class:"field-error", role:"alert", {tr_text(message)}}
                }
                if let Some(message) = notice() {
                    p {class:"form-help", role:"status", {tr(message)}}
                }
                ActionButton {onclick:submit, disabled:busy() || too_long || text.trim().is_empty(),
                    {if busy() {tr("Sending…")} else {tr("Send")}}
                }
            }
        }
        if can_read && (coordinator_available() || coordinator_history()) {
            ActionButton {onclick:move |_|coordinator_history.toggle(),
                {if coordinator_history() {tr("Current team chat")} else {tr("Coordinator chat history")}}}
        }
        if can_read {
            super::Journal {
                key:"{revision}:{coordinator_history()}", project, kind:Some(EventKind::TeamChat),
                coordinator_history:coordinator_history(), coordinator_available:Some(coordinator_available),
            }
        }
    }
}
