mod chat;
mod team;

use crate::{
    extension_panel::KeyedPanelSelect,
    localization::{tr, tr_text},
    project::Workspace,
    server_settings::ActionButton,
};
use acheflow_extension_api::client_execution::{Capability, ExecutionOutcome};
use acheflow_media_api::access::Permission as P;
use acheflow_media_api::project_events::{
    EventKind, EventPage, EventQuery, EventRecord, InteractionOutcome, ProjectEvent, RunTransition,
};
use acheflow_media_api::relay::RelayInput;
use dioxus_native::prelude::*;
use std::time::Duration;

#[component]
pub(super) fn History(project: Signal<Workspace>) -> Element {
    let mut view = use_signal(|| "all".to_owned());
    let mut coordinator_history = use_signal(|| false);
    let coordinator_available = use_signal(|| false);
    let can_read_events =
        crate::server_access::section_allowed(&[P::InteractiveView, P::InteractiveManage]);
    let can_read_chat = crate::server_access::section_allowed(&[P::ChatRead]);
    let can_read_team = crate::server_access::allows(P::TeamChatRead);
    let can_send_team = crate::server_access::allows(P::TeamChatSend);
    let mut options: Vec<(String, String)> = Vec::new();
    if can_read_events {
        options.extend([
            ("all".into(), tr("Project events").into()),
            ("donation".into(), tr("Donations").into()),
            ("interaction".into(), tr("Interactions").into()),
            ("client_execution".into(), tr("Client execution").into()),
            ("live_format".into(), tr("Live formats").into()),
            ("relay_route".into(), tr("Relay routes").into()),
            ("poll".into(), tr("Polls").into()),
        ]);
    }
    if can_read_chat {
        options.push(("chat".into(), tr("Platform chat").into()));
    }
    if can_read_team || can_send_team {
        options.push(("team".into(), tr("Team chat").into()));
    }
    let current = view();
    let selected = if options.iter().any(|(value, _)| *value == current) {
        current
    } else {
        options
            .first()
            .map(|(value, _)| value.clone())
            .unwrap_or_default()
    };
    let kind = match selected.as_str() {
        "donation" => Some(EventKind::Donation),
        "interaction" => Some(EventKind::Interaction),
        "client_execution" => Some(EventKind::ClientExecution),
        "live_format" => Some(EventKind::LiveFormat),
        "relay_route" => Some(EventKind::RelayRoute),
        "poll" => Some(EventKind::Poll),
        _ => None,
    };
    rsx! {
        section {class:"panel",
            div {class:"panel-heading", h2 {{tr("Event history")}}}
            div {class:"padded",
                if options.len() > 1 {
                    KeyedPanelSelect {
                        label:tr("Event type"),
                        value:selected.clone(),
                        options,
                        onselect:move |value:String| view.set(value),
                    }
                }
                if selected == "chat" {
                    chat::ChatHistory {project}
                } else if selected == "team" {
                    team::TeamChat {project, can_read:can_read_team, can_send:can_send_team}
                } else if can_read_events {
                    if coordinator_available() || coordinator_history() {
                        ActionButton {onclick:move |_|coordinator_history.toggle(),
                            {if coordinator_history() {tr("Current project history")} else {tr("Coordinator project history")}}}
                    }
                    div {
                        Journal {key:"{selected}:{coordinator_history()}", project, kind,
                            coordinator_history:coordinator_history(),
                            coordinator_available:Some(coordinator_available),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Journal(
    project: Signal<Workspace>,
    kind: Option<EventKind>,
    #[props(default)] coordinator_history: bool,
    #[props(default)] coordinator_available: Option<Signal<bool>>,
) -> Element {
    let mut before = use_signal(|| None::<u64>);
    let mut result = use_signal(|| None::<Result<EventPage, String>>);
    let target = use_memo(move || {
        let workspace = project.read();
        (
            crate::moderation::server_url(
                &workspace,
                match (coordinator_history, kind) {
                    (true, Some(EventKind::TeamChat)) => "/api/project-team-chat/history",
                    (true, _) => "/api/project-events/coordinator-history",
                    (false, _) => "/api/project-events",
                },
            ),
            workspace.id.clone(),
            (kind != Some(EventKind::TeamChat)).then(|| workspace.project_id.clone()),
        )
    });
    use_resource(move || {
        let (endpoint, workspace_id, project_id) = target();
        let query = EventQuery {
            project_id,
            workspace_id,
            kind,
            after: None,
            before: before(),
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
                    let page = crate::server_access::decode::<EventPage>(response).await?;
                    if page.records.iter().any(|row| !query.accepts(&row.input)) {
                        return Err("Invalid project event history.".into());
                    }
                    Ok::<_, String>(page)
                }
                .await;
                if !coordinator_history
                    && let (Some(mut available), Ok(page)) = (coordinator_available, &page)
                {
                    let advertised = if kind == Some(EventKind::TeamChat) {
                        page.coordinator_team_history
                    } else {
                        page.coordinator_event_history
                    };
                    if available() != advertised {
                        available.set(advertised);
                    }
                }
                result.set(Some(page));
                if query.before.is_some() {
                    break;
                }
                crate::scene_preview::pause(3000).await;
            }
        }
    });
    let current = result();
    let earlier = current
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .filter(|page| page.has_older)
        .and_then(|page| page.records.first().map(|record| record.cursor));
    rsx! {
        match current {
            None => rsx! {p {class:"form-help", role:"status", {tr("Loading events…")}}},
            Some(Err(error)) => rsx! {p {class:"field-error", role:"alert", {tr_text(error)}}},
            Some(Ok(page)) if page.records.is_empty() => rsx! {p {class:"form-help", {tr("No events yet")}}},
            Some(Ok(page)) => rsx! {
                ul {
                    for record in page.records.into_iter().rev() {
                        HistoryRow {key:"{record.cursor}", record}
                    }
                }
            },
        }
        div {class:"row",
            if let Some(cursor) = earlier {
                ActionButton {onclick:move |_|before.set(Some(cursor)), {tr("Earlier events")}}
            }
            if before().is_some() {
                ActionButton {onclick:move |_|before.set(None), {tr("Latest events")}}
            }
        }
    }
}

fn format_time(timestamp_ms: Option<u64>) -> String {
    timestamp_ms
        .and_then(|value| i64::try_from(value).ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|value| value.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_default()
}

#[component]
fn HistoryRow(record: EventRecord) -> Element {
    let source = match record.input.source.as_str() {
        "ui" => tr("Studio"),
        "team" => tr("Team chat"),
        "live" => tr("Live"),
        "relay" => tr("Relay"),
        source => source,
    };
    let time = format_time(Some(record.input.occurred_at_ms));
    let correction_revision = match &record.input.event {
        ProjectEvent::DonationCorrection {
            source_revision, ..
        } => Some(*source_revision),
        _ => None,
    };
    rsx! {
        li {class:"access-device-row",
            div {class:"access-device-copy",
                match record.input.event {
                    ProjectEvent::Donation { donation } | ProjectEvent::DonationCorrection { donation, .. } => rsx! {
                        strong {"{donation.display_name}"}
                        if let Some(revision) = correction_revision {
                            p {{tr("Donation correction")} " · {revision}"}
                        }
                        p {"{crate::interaction::money(donation.amount_minor, donation.decimal_places)} {donation.currency}"}
                        if !donation.message.is_empty() {p {"{donation.message}"}}
                    },
                    ProjectEvent::InteractionRequested { interaction_id, .. } => rsx! {
                        strong {"{interaction_id}"}
                        p {{tr("Interaction requested")}}
                    },
                    ProjectEvent::Interaction { interaction_id, outcome, .. } => rsx! {
                        strong {"{interaction_id}"}
                        p {{tr(match outcome {
                            InteractionOutcome::Completed => "Interaction completed",
                            InteractionOutcome::Failed => "Interaction failed",
                            InteractionOutcome::Unknown => "Interaction outcome unknown",
                        })}}
                    },
                    ProjectEvent::ClientExecution { action, outcome, .. } => rsx! {
                        strong {{tr(match action {
                            Capability::ChatSend => "Send chat message",
                            Capability::ChatDelete => "Delete chat message",
                            Capability::UserTimeout => "Time out user",
                            Capability::InteractionTrigger => "Trigger interaction",
                            _ => "Client execution",
                        })}}
                        p {{tr(match outcome {
                            ExecutionOutcome::Sent => "Client action completed",
                            ExecutionOutcome::Failed => "Client action failed",
                            ExecutionOutcome::Rejected => "Client action rejected",
                            ExecutionOutcome::Unknown => "Client action outcome unknown",
                        })}}
                    },
                    ProjectEvent::LiveFormat { orientation, transition, .. } => rsx! {
                        strong {{tr(orientation.label())}}
                        p {{tr(match transition {
                            RunTransition::Started => "Live format started",
                            RunTransition::Stopped => "Live format stopped",
                        })}}
                    },
                    ProjectEvent::RelayRoute { input, port, transition, .. } => {
                        let protocol = match input {
                            RelayInput::Rtmp => "RTMP",
                            RelayInput::Srt => "SRT",
                        };
                        rsx! {
                            strong {"{protocol} · {port}"}
                            p {{tr(match transition {
                                RunTransition::Started => "Relay route started",
                                RunTransition::Stopped => "Relay route stopped",
                            })}}
                        }
                    },
                    ProjectEvent::Poll { update } => rsx! {
                        strong {"{update.question}"}
                        p {{tr(match update.state.as_str() {
                            "active" => "Active",
                            "closing" => "Poll closing",
                            "completed" => "Poll completed",
                            _ => "Failed",
                        })} " · {update.channel_id}"}
                        for (index, (option, votes)) in update.options.iter().zip(&update.votes).enumerate() {
                            p {key:"{index}", "{option} · {votes}"}
                        }
                    },
                    ProjectEvent::TeamChat { message } => rsx! {
                        strong {"{message.author}"}
                        p {style:"white-space:pre-wrap; overflow-wrap:anywhere;", "{message.text}"}
                    },
                }
                p {class:"form-help", "{source} · {time}"}
            }
        }
    }
}
