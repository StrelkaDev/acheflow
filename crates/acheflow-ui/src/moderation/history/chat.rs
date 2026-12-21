use crate::{
    localization::{tr, tr_text},
    project::Workspace,
    server_settings::ActionButton,
};
use acheflow_media_api::server_membership::{
    ChatHistoryCursor, ChatHistoryEvent, ChatHistoryPage, ChatHistoryQuery, ChatHistoryRecord,
};
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn ChatHistory(project: Signal<Workspace>) -> Element {
    let mut before = use_signal(|| None::<ChatHistoryCursor>);
    let mut result = use_signal(|| None::<Result<ChatHistoryPage, String>>);
    let target = use_memo(move || {
        let workspace = project.read();
        (
            crate::moderation::server_url(&workspace, "/api/project-chat-history"),
            workspace.id.clone(),
        )
    });
    use_resource(move || {
        let (endpoint, workspace_id) = target();
        let cursor = before();
        let query = ChatHistoryQuery {
            workspace_id,
            epoch: cursor.as_ref().map(|cursor| cursor.epoch.clone()),
            before: cursor.map(|cursor| cursor.before),
        };
        result.set(None);
        async move {
            loop {
                let page = async {
                    let endpoint = endpoint.clone()?;
                    let response = crate::server_access::request(reqwest::Method::GET, &endpoint)?
                        .query(&query)
                        .timeout(Duration::from_secs(5))
                        .send()
                        .await
                        .map_err(|_| "Cannot reach the server.")?;
                    crate::server_access::decode::<ChatHistoryPage>(response).await
                }
                .await;
                result.set(Some(page));
                // Moderation can remove a message while an earlier page is open.
                crate::scene_preview::pause(3000).await;
            }
        }
    });
    let current = result.read();
    let older = current
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|page| page.older.clone());
    rsx! {
        match current.as_ref() {
            None => rsx! {p {class:"form-help", role:"status", {tr("Loading events…")}}},
            Some(Err(error)) => rsx! {p {class:"field-error", role:"alert", {tr_text(error.clone())}}},
            Some(Ok(page)) => rsx! {
                if page.gap {
                    p {class:"form-help", role:"status", {tr("That chat page has expired. Showing the latest available history.")}}
                }
                if page.records.is_empty() {
                    p {class:"form-help", {tr("No events yet")}}
                } else {
                    ul {
                        for record in &page.records {
                            {row(record)}
                        }
                    }
                }
            },
        }
        div {class:"row",
            if let Some(cursor) = older {
                ActionButton {onclick:move |_|before.set(Some(cursor.clone())), {tr("Earlier events")}}
            }
            if before().is_some() {
                ActionButton {onclick:move |_|before.set(None), {tr("Latest events")}}
            }
        }
    }
}

fn row(record: &ChatHistoryRecord) -> Element {
    let time = super::format_time(record.occurred_at_ms);
    rsx! {
        li {key:"{record.cursor}", class:"access-device-row",
            div {class:"access-device-copy",
                match &record.event {
                    ChatHistoryEvent::Message { display_name, text } => rsx! {
                        strong {"{display_name}"}
                        p {"{text}"}
                    },
                    ChatHistoryEvent::Redacted {} => rsx! {strong {{tr("Message hidden by moderation")}}},
                    ChatHistoryEvent::Delete { message_id } => rsx! {
                        strong {{tr("Chat message deleted")}}
                        p {"{message_id}"}
                    },
                    ChatHistoryEvent::Clear {} => rsx! {strong {{tr("Chat channel cleared")}}},
                }
                p {class:"form-help",
                    "{record.provider} · {record.channel_id}"
                    if !time.is_empty() { " · {time}" }
                }
            }
        }
    }
}
