mod permissions;
mod personal_chat;
mod rewards;
use crate::localization::{tr, tr_text, trf};
use crate::{
    control_client::ControlClient,
    live_client::{Action, LiveClient},
    server_settings::ActionButton,
};
use acheflow_client::catalog::ClientCatalog;
use acheflow_extension_api::interaction::{CommandRule, PollRequest};
use acheflow_media_api::access::Permission as P;
use acheflow_media_api::control::ControlAction;
use dioxus_native::{NodeHandle, prelude::*};
use std::rc::Rc;

#[component]
pub fn Notice() -> Element {
    let client = use_context::<ControlClient>();
    let live = use_context::<LiveClient>();
    let can_apply = Action::Apply.allowed();
    rsx! {
        crate::control_client::ConnectionNotice {}
        if let Some(error)=client.error.read().as_ref(){p{class:"field-error",role:"alert",{tr_text(error)}}}
        if (client.sync_conflict)() && try_consume_context::<crate::workspace_sync::WorkspaceSync>().is_none() {
            div{class:"panel-note row",
                button{disabled:(client.busy)() || (live.busy)(),onclick:move |_|client.resolve_sync_conflict(true),{tr("Use server workspace")}}
                button{disabled:(client.busy)() || (live.busy)(),onclick:move |_|client.resolve_sync_conflict(false),{tr("Keep local edits")}}
            }
        }
        if (can_apply || !crate::server_access::hosted_interface()) && client.connection.read().is_none() && client.state.read().as_ref().is_some_and(|s|s.workspace_id.as_deref()!=Some(client.project.read().id.as_str())) {
            div{class:"panel-note row",p{{tr("Apply this workspace to connect its chat and extensions.")}}
                if can_apply {button{disabled:live.media_controls_disabled(),onclick:move |_|live.command(Action::Apply),{tr("Apply workspace")}}}
            }
        }
    }
}
#[component]
pub fn Audience() -> Element {
    let client = use_context::<ControlClient>();
    let state = client
        .state
        .read()
        .clone()
        .filter(|s| s.workspace_id.as_deref() == Some(client.project.read().id.as_str()));
    let audience = state
        .as_ref()
        .map(|s| s.audience.clone())
        .unwrap_or_default();
    let total = audience
        .total
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".into());
    let peak = audience
        .peak
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".into());
    let history = state
        .as_ref()
        .map(|s| s.history.iter().rev().take(120).rev().collect::<Vec<_>>())
        .unwrap_or_default();
    let maximum = history
        .iter()
        .filter_map(|p| p.total)
        .max()
        .unwrap_or(1)
        .max(1) as f64;
    let points = history
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            p.total.map(|n| {
                format!(
                    "{:.1},{:.1}",
                    i as f64 * 600. / history.len().saturating_sub(1).max(1) as f64,
                    100. - n as f64 / maximum * 95.
                )
            })
        })
        .collect::<Vec<_>>()
        .join(" ");
    rsx! {section{class:"panel audience-panel",
        div{class:"panel-heading",h2{{tr("Audience")}}span{class:"badge",if audience.partial{{tr("Partial data")}}else{{tr("Current session")}}}}
        div{class:"stats padded",div{class:"stat",span{class:"stat-label",{tr("CURRENT VIEWERS")}}strong{"{total}"}p{{tr("Sum across platforms")}}}div{class:"stat",span{class:"stat-label",{tr("SESSION PEAK")}}strong{"{peak}"}p{{tr("Simultaneous sampled audience")}}}}
        if !points.is_empty(){svg{class:"audience-chart",view_box:"0 0 600 110",role:"img","aria-label":tr("Current session viewer history"),polyline{points:"{points}",fill:"none",stroke:"#ff975c",stroke_width:"2"}}}
        if audience.channels.is_empty(){p{class:"padded form-help",{tr("Connect a platform to see its audience.")}}}
        for channel in audience.channels {
            div{class:"audience-row",strong{"{channel.sample.platform} / {channel.sample.channel_id}"}span{if let Some(count)=channel.current{{trf("{0} viewers", &[&count])}}else if channel.stale{{tr("Data is stale")}}else{{tr("Unavailable")}}}
                if let Some(unique)=channel.unique {p{class:"form-help",{trf("Unique viewers: {0} · {1} · ", &[&unique.value, &unique.scope])},"{date(unique.period_start_ms)} – {date(unique.period_end_ms)}",if unique.provisional{{tr(" · Provisional")}}}}
            }
        }
    }}
}
fn date(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms.min(i64::MAX as u64) as i64)
        .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "Unknown period".into())
}

#[derive(Clone, Copy)]
struct ChatDraft {
    text: Signal<String>,
    targets: Signal<Vec<String>>,
    sender: Signal<String>,
    queued: Signal<bool>,
    personal_pending: Signal<Option<personal_chat::PendingSend>>,
}

pub fn use_chat_draft(project: Signal<crate::project::Workspace>) {
    let mut text = use_signal(String::new);
    let mut targets = use_signal(Vec::new);
    let mut sender = use_signal(String::new);
    let mut queued = use_signal(|| false);
    let mut personal_pending = use_signal(|| None);
    use_context_provider(|| ChatDraft {
        text,
        targets,
        sender,
        queued,
        personal_pending,
    });
    let access = try_consume_context::<crate::server_access::AccessState>();
    let identity = use_memo(move || {
        let workspace = project.read();
        (
            workspace.id.clone(),
            workspace.server_url.clone(),
            access.and_then(|a| {
                a.session
                    .read()
                    .as_ref()
                    .map(|s| (s.server_id.clone(), s.user.id.clone()))
            }),
        )
    });
    use_effect(move || {
        let _ = identity();
        text.set(String::new());
        targets.set(Vec::new());
        sender.set(String::new());
        queued.set(false);
        personal_pending.set(None);
    });
}

#[component]
fn ChatIcon(path: String) -> Element {
    rsx! {svg{class:"chat-icon",view_box:"0 0 24 24","aria-hidden":"true","focusable":"false",path{d:path,fill:"currentColor",fill_rule:"evenodd"}}}
}
fn chat_brand(catalog: &ClientCatalog, id: &str) -> (String, String) {
    let installed = catalog.installed.get(id);
    let path = installed
        .and_then(|i| i.manifest.chat_presentation.as_ref())
        .map(|p| p.icon_path.clone())
        .unwrap_or_else(|| "M2 3h20v14H9l-5 4v-4H2Zm2 2v10h2v2l3-2h11V5Z".into());
    let name = installed
        .map(|i| i.manifest.name.clone())
        .unwrap_or_else(|| id.into());
    (path, name)
}
fn chat_channel_help(
    catalog: &ClientCatalog,
    channel: &acheflow_extension_api::integration::Channel,
) -> String {
    let access = if channel.capabilities.iter().any(|c| c == "chat.send") {
        "Receive and send"
    } else {
        "Read only"
    };
    let help = catalog
        .installed
        .get(&channel.extension_id)
        .and_then(|i| i.manifest.chat_presentation.as_ref())
        .map(|p| p.help.as_str())
        .unwrap_or_default();
    format!("{} · {} · {access}. {help}", channel.label, channel.id)
}

// Compare with the previous layout so appended messages and resizes do not
// look like the reader scrolling away from the end.
fn chat_scroll_target(previous_end: Option<f64>, y: f64, end: f64) -> f64 {
    if previous_end.is_none_or(|old| y >= old - 2.) {
        end
    } else {
        y.min(end)
    }
}

fn use_chat_scroll() -> Signal<Option<NodeHandle>> {
    let history = use_signal(|| None::<NodeHandle>);
    use_future(move || async move {
        let mut previous = None;
        let mut anchor: Option<(blitz_dom::NodeId, f64)> = None;
        loop {
            crate::scene_preview::pause(80).await;
            let Some(handle) = history.peek().clone() else {
                continue;
            };
            let id = handle.node_id();
            let Some(doc) = handle.try_doc() else {
                continue;
            };
            let Some(node) = doc.get_node(id) else {
                continue;
            };
            if node.client_height() <= 0. {
                continue;
            }
            let end = f64::from((node.scroll_height() - node.client_height()).max(0.));
            let y = node.scroll_offset().y;
            let width = node.client_width();
            let old = previous.filter(|(last, _, _)| *last == id);
            let mut target = chat_scroll_target(old.map(|(_, end, _)| end), y, end);
            // Reflow changes the heights of earlier messages. Keep the first
            // visible message at the same offset, not the old pixel position.
            if old.is_some_and(|(_, _, last_width)| last_width != width)
                && let Some((child, inset)) = anchor
                && let Some(message) = doc.get_node(child).filter(|n| n.parent == Some(id))
            {
                target = (f64::from(message.final_layout().location.y) + inset).clamp(0., end);
            }
            anchor = if target >= end - 2. {
                None
            } else {
                node.children.iter().find_map(|&child| {
                    let layout = doc.get_node(child)?.final_layout();
                    let inset = target - f64::from(layout.location.y);
                    (layout.size.height > 0. && inset < f64::from(layout.size.height))
                        .then_some((child, inset))
                })
            };
            previous = Some((id, end, width));
            drop(doc);
            if (target - y).abs() > 0.5 {
                handle
                    .doc_mut()
                    .scroll_to(id, 0., target, blitz_dom::ScrollBehavior::Instant);
            }
        }
    });
    history
}

#[component]
pub fn ChatPanel() -> Element {
    let mut history = use_chat_scroll();
    let client = use_context::<ControlClient>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let ChatDraft { text, .. } = use_context::<ChatDraft>();
    let state = client
        .state
        .read()
        .clone()
        .filter(|s| s.workspace_id.as_deref() == Some(client.project.read().id.as_str()))
        .unwrap_or_default();
    let mut channels = state
        .channels
        .iter()
        .filter(|c| {
            c.capabilities
                .iter()
                .any(|s| s == "chat.read" || s == "chat.send")
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut remote_only = Vec::new();
    for sender in state
        .chat_senders
        .iter()
        .filter(|sender| sender.sender.route.is_some())
    {
        if !channels
            .iter()
            .any(|channel| channel.key() == sender.target)
            && let Some((provider, channel)) = sender.target.split_once(':')
        {
            channels.push(acheflow_extension_api::integration::Channel {
                stream_id: None,
                player_url: None,
                extension_id: provider.into(),
                id: channel.into(),
                label: sender
                    .channel_label
                    .clone()
                    .unwrap_or_else(|| sender.target.clone()),
                capabilities: vec!["chat.send".into()],
                constraints: Default::default(),
            });
            remote_only.push(sender.target.clone());
        }
    }
    rsx! {
        section{class:"panel chat-panel",
            div{class:"panel-heading",h2{{tr("Chat")}}if channels.is_empty() && state.chat.entries.is_empty(){span{class:"form-help",{tr("No connected channel")}}}}
            Notice{}
            if crate::server_access::section_allowed(&[P::ChatRead]) {div{class:"chat-history",role:"log","aria-label":tr("Chat messages"),
                onmounted:move |e|history.set(e.data().downcast::<NodeHandle>().cloned()),
                if state.chat.entries.is_empty(){p{class:"form-help",{tr("Messages will appear when a connected channel receives chat.")}}}
                for entry in state.chat.entries.clone() {
                    {
                        let (icon, name) = chat_brand(&catalog, &entry.message.platform);
                        let channel = channels.iter().find(|c|c.extension_id==entry.message.platform && c.id==entry.message.channel_id);
                        let help = channel.map(|c|chat_channel_help(&catalog,c)).unwrap_or_else(||format!("{name} · {}",entry.message.channel_id));
                        rsx!{div{key:"{entry.cursor}",class:"chat-message",
                            span{class:"chat-origin chat-tooltip",tabindex:"0","aria-label":help.clone(),title:help.clone(),ChatIcon{path:icon}span{class:"chat-tooltip-text",role:"tooltip","{help}"}}
                            strong{"{entry.message.display_name}"}
                            if !entry.deleted && entry.merged_into.is_none() && let Some(channel) = channel
                                && !remote_only.contains(&channel.key()) && (crate::server_access::allows(P::ChatDelete) || crate::server_access::allows(P::UserTimeout)) {
                                personal_chat::MessageActions {
                                    key:"{entry.cursor}:{entry.message.message_id}:{channel.stream_id:?}",
                                    channel:channel.clone(),
                                    target:acheflow_media_api::direct_action::ModerationTarget {
                                        cursor:entry.cursor, message_id:entry.message.message_id.clone(), user_id:entry.message.user_id.clone()
                                    },
                                    author:entry.message.display_name.clone()
                                }
                            }
                            span{class:"chat-body",if entry.deleted{{tr("Message deleted")}}else{"{entry.message.text}"}}
                            for delivery in entry.delivery {
                                {
                                    let provider = delivery.channel.split(':').next().unwrap_or_default();
                                    let (icon, name) = chat_brand(&catalog, provider);
                                    let help = format!("{name} · {}: {}{}", delivery.channel, tr_text(&delivery.state), delivery.error.as_ref().map(|e|format!(" · {e}")).unwrap_or_default());
                                    rsx!{span{class:"chat-delivery chat-tooltip",tabindex:"0",title:help.clone(),"aria-label":help.clone(),ChatIcon{path:icon}span{class:"chat-delivery-state","{delivery_symbol(&delivery.state)}"}span{class:"chat-tooltip-text",role:"tooltip","{help}"}}}
                                }
                            }
                        }}
                    }
                }
            }}
            if crate::server_access::section_allowed(&[P::ChatSend, P::ServerChatSend]) {personal_chat::Composer{channels,text,senders:state.chat_senders,remote_only}}
        }
    }
}

fn delivery_symbol(state: &str) -> &'static str {
    match state {
        "sent" => "✓",
        "failed" => "!",
        "pending" | "queued" => "…",
        _ => "?",
    }
}

#[component]
pub fn InteractivePage(
    #[props(default)] relay_mode: bool,
    #[props(default)] read_only: bool,
) -> Element {
    let client = use_context::<ControlClient>();
    let mut channel = use_signal(String::new);
    let mut question = use_signal(String::new);
    let mut options = use_signal(|| "Yes; No".to_owned());
    let state = client
        .state
        .read()
        .clone()
        .filter(|s| s.workspace_id.as_deref() == Some(client.project.read().id.as_str()))
        .unwrap_or_default();
    let channels = state
        .channels
        .iter()
        .filter(|c| c.capabilities.iter().any(|s| s == "poll.create"))
        .map(|c| c.key())
        .collect::<Vec<_>>();
    let target = if channels.contains(&channel()) {
        channel()
    } else {
        String::new()
    };
    let poll_target = target.clone();
    let can_manage = !read_only && crate::server_access::section_allowed(&[P::InteractiveManage]);
    let can_edit_rules = can_manage && crate::server_access::section_allowed(&[P::ScenesManage]);
    rsx! {
        div{class:"page-heading",div{h1{{tr("Interactive")}}p{if relay_mode {{tr("Polls and viewer activity from connected channels.")}}else{{tr("Polls and viewer interactions with your scenes.")}}}}}
        if !read_only {Notice{}}
        if can_manage {div{class:"interaction-channel",
            crate::live::Choice{label:tr("Channel"),value:target.clone(),choices:std::iter::once("All channels".to_owned()).chain(channels.iter().map(|key|state.channels.iter().find(|c|c.key()==*key).map(|c|c.label.clone()).unwrap_or_else(||key.clone()))).collect::<Vec<_>>(),values:Some(std::iter::once(String::new()).chain(channels.iter().cloned()).collect::<Vec<_>>()),change:move |id|channel.set(id)}
            if channels.is_empty(){p{class:"form-help",if relay_mode {{tr("Connect a channel in Extensions to start polls.")}}else{{tr("Connect a channel in Extensions to start polls and configure commands.")}}}}
        }}
        div{class:"interaction-grid",
                section{class:"panel",div{class:"panel-heading",h2{{tr("Polls")}}}
                    if can_manage {div{class:"padded",label{class:"field",span{{tr("Question")}}input{value:"{question}",maxlength:500,oninput:move|e|question.set(e.value())}}label{class:"field",span{{tr("Options, separated by ;")}}input{value:"{options}",oninput:move|e|options.set(e.value())}}button{disabled:(client.busy)() || channels.is_empty() || question().trim().is_empty(),onclick:move |_|client.command(ControlAction::CreatePoll{poll:PollRequest{question:question(),options:options().split(';').map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect::<Vec<_>>(),channels:if poll_target.is_empty(){vec![]}else{vec![poll_target.clone()]},duration_seconds:60}}),{tr("Start 60-second poll")}}p{class:"form-help",{tr("Results are updated by the selected extensions.")}}}}
                    for poll in state.polls.iter().rev().take(5).cloned(){div{class:"poll-result",strong{"{poll.question}"}for (index,option) in poll.options.iter().enumerate(){p{"{index+1}. {option} — {poll.votes[index]}"}}for target in poll.targets.clone() {p{class:"form-help","{target.channel}: "{tr_text(&target.state)}}if let Some(error)=target.error{p{class:"field-error",{tr_text(&error)}}}}if poll.closed {p{class:"form-help",if poll.cancelled{{tr("Cancelled")}}else{{tr("Closed")}}}} else if poll.targets.iter().all(|t| t.state=="closing") {p{class:"form-help",{tr("Collecting final results…")}}} else if can_manage {div{class:"row",button{onclick:move |_|client.command(ControlAction::ClosePoll{id:poll.id,cancel:false}),{tr("Close")}}button{onclick:move |_|client.command(ControlAction::ClosePoll{id:poll.id,cancel:true}),{tr("Cancel")}}}}}}
                }
            if can_edit_rules && relay_mode {
                if state.interactions.iter().any(|interaction| interaction.action.is_none())
                    || state.interaction_executors.iter().any(|offer| !offer.interactions.is_empty()) {
                    section {class:"panel",
                        div {class:"panel-heading",h2 {{tr("Interactions")}}}
                        div {class:"padded",
                            {interaction_triggers(
                                state.interactions.iter().filter(|interaction| interaction.action.is_none()).cloned(),
                                &state.extensions,
                                &state.interaction_executors,
                                state.workspace_command_routing,
                            )}
                        }
                    }
                }
            } else if can_edit_rules {
                if state.workspace_command_routing && crate::server_access::allows_all(&[P::ChatRead,P::InteractiveManage,P::ScenesManage]){
                    rewards::Rewards{key:"{client.project.read().id}:{client.project.read().project_id.as_str()}:{client.project.read().server_url}"}
                }
                CommandEditor{channel:state.channels.iter().find(|c|c.capabilities.iter().any(|s|s=="chat.send")).map(|c|c.key()).unwrap_or_default()}
            } else if read_only && !state.interactions.is_empty() {
                section {class:"panel",
                    div {class:"panel-heading",h2 {{tr("Interactions")}}}
                    div {class:"padded",
                        for interaction in &state.interactions {
                            p {key:"{interaction.id}","{interaction.label}"}
                        }
                    }
                }
            }
            section{class:"panel",div{class:"panel-heading",h2{{tr("Donations")}}}div{class:"padded",if state.donations.is_empty(){p{class:"form-help",{tr("Incoming donations appear here.")}}}for donation in state.donations.iter().rev(){div{class:"row",strong{"{donation.display_name}"}span{"{money(donation.amount_minor,donation.decimal_places)} {donation.currency}"}span{"{donation.message}"}}}}}
        }
    }
}

#[component]
fn CommandEditor(channel: String) -> Element {
    let client = use_context::<ControlClient>();
    let mut name = use_signal(|| "spin".to_owned());
    let mut scene = use_signal(|| 0u32);
    let mut object = use_signal(|| 0u64);
    let mut role = use_signal(|| "moderator".to_owned());
    let state = client
        .state
        .read()
        .clone()
        .filter(|s| s.workspace_id.as_deref() == Some(client.project.read().id.as_str()))
        .unwrap_or_default();
    let mut interaction_id = use_signal(String::new);
    let selected_interaction = state
        .interactions
        .iter()
        .find(|i| i.id == interaction_id())
        .cloned();
    let interaction_key = selected_interaction
        .as_ref()
        .map(|i| i.id.clone())
        .unwrap_or_default();
    let interaction_label = selected_interaction
        .as_ref()
        .map(|i| i.label.clone())
        .unwrap_or_else(&*name);
    let scenes = client.project.read().scenes.clone();
    let scene_id = if scene() == 0 {
        scenes.first().map(|s| s.id).unwrap_or(0)
    } else {
        scene()
    };
    let objects = scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.spatial.as_ref())
        .map(|s| s.objects.clone())
        .unwrap_or_default();
    let object_id = if object() == 0 {
        objects.first().map(|o| o.id).unwrap_or(0)
    } else {
        object()
    };
    rsx! {section{class:"panel",div{class:"panel-heading",h2{{tr("Chat commands")}}}div{class:"padded",
        label{class:"field",span{{tr("Command (without !)")}}input{value:"{name}",maxlength:32,oninput:move|e|name.set(e.value())}}
        crate::live::Choice{label:tr("Scene"),value:scene_id.to_string(),choices:scenes.iter().map(|s|s.name.clone()).collect::<Vec<_>>(),values:Some(scenes.iter().map(|s|s.id.to_string()).collect::<Vec<_>>()),change:move |id:String|{scene.set(id.parse().unwrap_or(0));object.set(0);}}
        crate::live::Choice{label:tr("Object"),value:object_id.to_string(),choices:objects.iter().map(|o|o.name.clone()).collect::<Vec<_>>(),values:Some(objects.iter().map(|o|o.id.to_string()).collect::<Vec<_>>()),change:move |id:String|object.set(id.parse().unwrap_or(0))}
        crate::live::Choice{label:tr("Who may use it"),value:role(),choices:vec!["Moderators".into(),"Broadcaster".into(),"Everyone".into()],localize_options:true,values:Some(vec!["moderator".into(),"broadcaster".into(),String::new()]),change:move |value|role.set(value)}
        button{disabled:channel.is_empty() || object_id==0 || (client.busy)(),onclick:move |_|client.command(ControlAction::SetCommand{command:CommandRule{name:name(),channel:channel.clone(),roles:if role().is_empty(){vec![]}else{vec![role()]},cooldown_ms:5000,scene_id,object_id,rotation:[0.,45.,0.],enabled:true}}),{tr("Bind to 45° Y rotation")}}
        crate::live::Choice{label:tr("Interaction"),value:interaction_key.clone(),choices:std::iter::once("New interaction".into()).chain(state.interactions.iter().map(|i|i.label.clone())).collect::<Vec<_>>(),values:Some(std::iter::once(String::new()).chain(state.interactions.iter().map(|i|i.id.clone())).collect::<Vec<_>>()),change:move|id|interaction_id.set(id)}
        button{disabled:object_id==0 || (client.busy)(),onclick:move |_|client.command(ControlAction::SetInteraction{interaction:acheflow_extension_api::integration::Interaction {id:if interaction_key.is_empty(){name()}else{interaction_key.clone()},label:interaction_label.clone(),action:Some(acheflow_extension_api::integration::SceneAction {scene_id,object_id,rotation:[0.,45.,0.]}),enabled:true}}),{tr("Save interaction binding")}}
        {interaction_triggers(state.interactions,&state.extensions,&state.interaction_executors,state.workspace_command_routing)}
        p{class:"form-help",{tr("Five-second cooldown. Select a 3D object to enable the binding.")}}
        for rule in state.commands.clone(){div{class:"row command-row",span{"!{rule.name}"}button{onclick:{let mut rule=rule.clone();rule.enabled = !rule.enabled;move |_|client.command(ControlAction::SetCommand{command:rule.clone()})},if rule.enabled{{tr("Disable")}}else{{tr("Enable")}}}}}
    }}}
}

fn interaction_triggers(
    interactions: impl IntoIterator<Item = acheflow_extension_api::integration::Interaction>,
    extensions: &[acheflow_media_api::control::ExtensionStatus],
    executors: &[acheflow_media_api::remote_chat::InteractionExecutor],
    routed: bool,
) -> Element {
    let mut interactions: Vec<_> = interactions.into_iter().collect();
    for interaction in executors.iter().flat_map(|offer| &offer.interactions) {
        if !interactions.iter().any(|entry| entry.id == *interaction) {
            interactions.push(acheflow_extension_api::integration::Interaction {
                id: interaction.clone(),
                label: interaction.clone(),
                action: None,
                enabled: true,
            });
        }
    }
    rsx! {
        for interaction in interactions {
            {
                let inactive = interaction.id.split_once(':').is_some_and(|(origin,_)| {
                    origin!="acheflow" && !extensions.iter().any(|extension| {
                        extension.id==origin && !matches!(extension.state.as_str(),"stopped"|"failed")
                    })
                });
                let targets = executors.iter().filter(|executor| executor.supports(&interaction.id)).cloned().collect();
                rsx! {InteractionTrigger{key:"{interaction.id}", interaction, inactive, routed, targets}}
            }
        }
    }
}

#[component]
fn InteractionTrigger(
    interaction: acheflow_extension_api::integration::Interaction,
    inactive: bool,
    routed: bool,
    targets: Vec<acheflow_media_api::remote_chat::InteractionExecutor>,
) -> Element {
    let client = use_context::<ControlClient>();
    let mut selected = use_signal(String::new);
    let options: Vec<_> = targets
        .iter()
        .filter_map(|offer| {
            let route = offer.target.route.as_ref()?;
            let server = offer.server_name.as_ref().map_or_else(
                || route.server_id.clone(),
                |name| format!("{name} ({})", route.server_id),
            );
            let provider = interaction.id.split(':').next().unwrap_or_default();
            let label = offer.target.client.as_ref().map_or_else(
                || format!("{server} / scene.{provider}"),
                |client| format!("{server} / device.{provider} / {}", client.client_id),
            );
            Some((
                serde_json::to_string(&offer.target).ok()?,
                label,
                offer.target.clone(),
            ))
        })
        .collect();
    let target = options
        .iter()
        .find(|(value, _, _)| value == &selected())
        .or_else(|| {
            if selected().is_empty() && options.len() == 1 {
                options.first()
            } else {
                None
            }
        });
    let value = target
        .map(|(value, _, _)| value.clone())
        .unwrap_or_default();
    let action = if routed {
        target.map(|(_, _, executor)| ControlAction::TriggerInteractionOn {
            id: interaction.id.clone(),
            executor: executor.clone(),
        })
    } else {
        interaction
            .enabled
            .then(|| ControlAction::TriggerInteraction {
                id: interaction.id.clone(),
            })
            .filter(|_| !inactive)
    };
    rsx! {
        div {class:"row",
            span {"{interaction.label}"}
            if routed && (!options.is_empty() || !selected().is_empty()) {
                select {value, aria_label:tr("Interaction executor"), onchange:move |event| selected.set(event.value()),
                    option {value:"",{tr("Choose executor")}}
                    for (value,label,_) in options {
                        option {key:"{value}",value,"{label}"}
                    }
                }
            }
            button {disabled:!interaction.enabled || action.is_none() || (client.busy)(),
                onclick:move |_| {if let Some(action) = action.clone() { client.command(action); }},
                {tr("Trigger")}
            }
        }
    }
}
#[component]
pub fn ExtensionsPage() -> Element {
    let client = use_context::<ControlClient>();
    let live = use_context::<LiveClient>();
    let workspace = client.project.read().clone();
    let snapshot = client.state.read().clone().unwrap_or_default();
    let extensions = snapshot.extensions.clone();
    let local = use_context::<Rc<ClientCatalog>>();
    let client_visible =
        crate::server_access::section_allowed(&[P::ChatSend, P::ChatDelete, P::UserTimeout]);
    let server_visible = crate::server_access::section_allowed(&[
        P::ExtensionsConfigure,
        P::ExtensionsRun,
        P::ExtensionsUpload,
        P::ExtensionsInstall,
    ]);
    let scope = use_signal(|| {
        if local.installed.is_empty() && local.errors.is_empty() {
            1
        } else {
            0
        }
    });
    let current = match (client_visible, server_visible) {
        (true, true) => scope(),
        (true, false) => 0,
        _ => 1,
    };
    let mut client_loaded = use_signal(|| current == 0);
    use_effect(use_reactive((&current,), move |(current,)| {
        if current == 0 && !*client_loaded.peek() {
            client_loaded.set(true);
        }
    }));
    let mut handles: Signal<[Option<NodeHandle>; 2]> = use_signal(|| [None, None]);
    let client_label = if cfg!(target_arch = "wasm32") {
        "Browser client"
    } else {
        "Desktop client"
    };
    let server = crate::media::server_url(&workspace, "").unwrap_or_else(|e| e);
    rsx! {
        div {class:"page-heading",div {h1 {{tr("Extensions")}}p {{tr("Integrations and logic for this workspace.")}}}}
        if client_visible && server_visible {nav{class:"subnav extension-scope-tabs",role:"tablist","aria-label":tr("Extension scope"),
            for (index,label) in [(0,"Client"),(1,"Server")] {
                button{class:if current==index{"selected"}else{""},role:"tab",id:if index==0{"extensions-tab-client"}else{"extensions-tab-server"},
                    "aria-selected":(current==index).to_string(),"aria-controls":if index==0{"extensions-panel-client"}else{"extensions-panel-server"},tabindex:if current==index{0}else{-1},
                    onmounted:move |e|handles.write()[index]=e.data().downcast::<NodeHandle>().cloned(),
                    onclick:move |_|select_extension_scope(scope,handles,index),
                    onkeydown:move |event|{
                        let next=match event.key(){
                            Key::Named(NamedKey::ArrowLeft|NamedKey::ArrowRight)=>1-index,
                            Key::Named(NamedKey::Home)=>0,
                            Key::Named(NamedKey::End)=>1,
                            Key::Named(NamedKey::Enter)=>index,
                            Key::Character(value) if value==" "=>index,
                            _=>return,
                        };
                        event.prevent_default();select_extension_scope(scope,handles,next);
                    },
                    {tr(label)}
                }
            }
        }}
        if client_visible {section{class:"extension-scope-panel",id:"extensions-panel-client",role:if server_visible {"tabpanel"} else {"region"},"aria-labelledby":server_visible.then_some("extensions-tab-client"),"aria-label":(!server_visible).then(||tr("Client")),hidden:current!=0,tabindex:0,
            p{class:"form-help extension-scope-context",{tr(client_label)}" · {workspace.name}"}
            div{class:"extension-scope-intro",h2{{tr("Your accounts")}}p{class:"form-help",{tr("Send messages and moderate shared chat with your own account. Accounts and settings belong to this device.")}}}
            for error in &local.errors {p{class:"field-error",{tr_text(error)}}}
            if local.installed.is_empty() {p{class:"form-help",{tr("No integrations are installed in this client.")}}}
            if client_loaded() {for (id,installed) in &local.installed {
                ClientIntegrationCard {key:"client:{workspace.id}:{id}",id:id.clone(),name:installed.manifest.name.clone()}
            }
            }
            crate::extension_packages::Packages {server:false}
        }}
        if server_visible {section{class:"extension-scope-panel",id:"extensions-panel-server",role:if client_visible {"tabpanel"} else {"region"},"aria-labelledby":client_visible.then_some("extensions-tab-server"),"aria-label":(!client_visible).then(||tr("Server")),hidden:current!=1,tabindex:0,
            p{class:"form-help extension-scope-context",{trf("Server: {0}", &[&server])}}
            div{class:"extension-scope-intro",h2{{tr("Shared studio integrations")}}p{class:"form-help",{tr("The server collects chat once for everyone, using its own account. Your role controls which settings you can change.")}}}
            Notice {}
            if !crate::server_access::allows(acheflow_media_api::access::Permission::ExtensionsConfigure) {ServerProviders {}}
            if current==1 {crate::client_authorization::server_settings::ServerSettings {}}
            if crate::control_client::state_visible() && client.state.read().is_none() && client.connection.read().is_none(){p{class:"form-help",{tr("Connecting to the selected server…")}}}
            if client.state.read().is_some() && extensions.is_empty() {p{class:"form-help",{tr("No logic extensions are installed on this server.")}}}
            for status in extensions {
                ExtensionCard {key:"server:{server}:{workspace.id}:{status.id}", id:status.id, name:status.name, busy:(live.busy)()}
            }
            permissions::WorkspacePermissions {}
            crate::extension_packages::Packages {server:true}
            if current==1 {crate::client_authorization::legacy_accounts::LegacyAccounts {}}
        }}
    }
}

#[component]
fn ServerProviders() -> Element {
    let client = use_context::<ControlClient>();
    let providers: Vec<_> = client
        .state
        .read()
        .as_ref()
        .map(|s| {
            s.server_providers
                .iter()
                .filter(|p| p.server_owned)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if providers.is_empty() {
        return rsx! {};
    }
    rsx! {section {class:"panel server-providers",div {class:"panel-heading",div {h2 {{tr("Server integrations")}}p {class:"form-help",{tr("These channels are managed by the server, independently of this client.")}}}}
        div {class:"padded",for provider in providers {
            div {key:"{provider.provider}",class:"server-provider row",strong {"{provider.name}"} span{class:"badge",{provider.version.as_deref().unwrap_or_else(||tr("Unversioned"))}}
                span {class:"badge",match provider.state.as_str(){"running"=>"Connected","needs_authorization"=>"Account authorization required","not_authorized"=>"Channel permission required","channel_mismatch"=>"Reconnect to select the account channel","reconnecting"=>"Reconnecting","failed"=>"Unavailable","stopped"=>"Stopped",_=>"Connecting"}}
                if let Some(channel)=provider.channel_id {span {class:"form-help",{trf("Channel: {0}", &[&channel])}}}
            }
        }}
    }}
}

fn select_extension_scope(
    mut selected: Signal<usize>,
    handles: Signal<[Option<NodeHandle>; 2]>,
    index: usize,
) {
    selected.set(index);
    let handle = handles.peek()[index].clone();
    // Defer focus until event dispatch releases Blitz's document borrow.
    spawn(async move {
        if let Some(handle) = handle {
            handle.doc_mut().set_focus_to(handle.node_id());
        }
    });
}

#[component]
fn ExtensionCard(id: String, name: String, busy: bool) -> Element {
    let client = use_context::<ControlClient>();
    let snapshot = client.state.read().clone().unwrap_or_default();
    let active = snapshot.workspace_id.as_deref() == Some(client.project.read().id.as_str());
    let status = snapshot
        .extensions
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .unwrap_or_default();
    let settings = client
        .project
        .read()
        .extensions
        .get(&id)
        .cloned()
        .unwrap_or_default();
    let enabled = settings.enabled;
    let error = client
        .extension_errors
        .read()
        .get(&id)
        .cloned()
        .or_else(|| {
            if active && enabled {
                status.error.clone()
            } else {
                None
            }
        });
    let body_id = format!("extension-{id}");
    let toggle_id = id.clone();
    let keyboard_id = id.clone();
    let capabilities = status.capabilities.join(", ");
    let state_label = if !enabled {
        None
    } else if !active {
        Some("Apply workspace to start")
    } else {
        match status.state.as_str() {
            "running" => None,
            "waiting_for_client" => Some("Waiting for a client executor"),
            "connecting" => Some("Connecting"),
            "reconnecting" => Some("Reconnecting"),
            "needs_authorization" => Some("Connect an account"),
            "failed" => Some("Failed"),
            _ => Some("Ready to start"),
        }
    };
    let unavailable = busy || (client.busy)();
    rsx! {
        section {class:if enabled {"panel extension-card enabled"} else {"panel extension-card"},
            div {class:"panel-heading",
                div {class:"extension-identity",h2 {"{name}"} span{class:"badge",{status.version.as_deref().unwrap_or_else(||tr("Unversioned"))}} if let Some(label) = state_label {span {class:"badge",{tr(label)}}}}
                button {class:if enabled {"extension-toggle selected"} else {"extension-toggle"},
                    role:"switch", "aria-label":trf("Enable {0} for this workspace", &[&name]), "aria-checked":enabled.to_string(),
                    "aria-expanded":enabled.to_string(), "aria-controls":body_id.clone(), disabled:unavailable,
                    onclick:move |_|client.set_extension(toggle_id.clone(), !enabled),
                    onkeydown:move |event| {
                        if !unavailable && (event.key() == Key::Named(NamedKey::Enter) || event.key() == Key::Character(" ".into())) {
                            event.prevent_default();
                            client.set_extension(keyboard_id.clone(), !enabled);
                        }
                    },
                    if enabled {{tr("Enabled")}} else {{tr("Disabled")}}
                }
            }
            if enabled {
                div {class:"padded extension-settings",id:body_id.clone(),
                    div{class:"extension-fields",for setting in status.settings.iter().filter(|s|!s.secret && !s.toggle).cloned() {
                        ExtensionSetting {key:"{setting.id}",extension:id.clone(),setting,local:false}
                    }}
                    div{class:"extension-functions",for setting in status.settings.iter().filter(|s|!s.secret && s.toggle).cloned(){ExtensionSetting{key:"{setting.id}",extension:id.clone(),setting,local:false}}}
                    if active {
                        if let Some(instance) = status.instance_id {
                            EntryPanel{key:"{instance}",entries:status.entries,values:status.entry_values,config:snapshot.extension_settings.get(&id).map(|s|s.config.clone()).unwrap_or_default(),busy:unavailable || !crate::server_access::allows_all(&acheflow_media_api::access::Permission::EXTENSION_PANEL_ACTION),
                                invoke:{let id=id.clone();move |call|client.command(ControlAction::InvokeEntry{id:id.clone(),instance_id:instance.clone(),call})}}
                        }
                        if let Some(account) = status.account {p {{trf("Account: {0}", &[&account])}}}
                        if !capabilities.is_empty() {p {class:"form-help",{trf("Capabilities: {0}", &[&capabilities])}}}
                        for panel in snapshot.panels.iter().filter(|p| p.extension_id == id) {
                            {crate::extension_panel::render(panel)}
                        }
                    }
                }
            }
            if let Some(error) = error {div {class:"panel-note",p {class:"field-error",role:"alert",{tr_text(&error)}}}}
        }
    }
}

#[component]
pub(crate) fn ExtensionSetting(
    extension: String,
    setting: acheflow_extension_api::integration::Setting,
    local: bool,
) -> Element {
    let mut client = use_context::<ControlClient>();
    let workspace = client.project.read();
    let settings = if local {
        &workspace.client_extensions
    } else {
        &workspace.extensions
    };
    let value = settings
        .get(&extension)
        .and_then(|s| s.config.get(&setting.id))
        .cloned()
        .or_else(|| setting.default_value.clone())
        .unwrap_or_default();
    drop(workspace);
    if setting.toggle {
        let permission = !local
            && client.state.read().as_ref().is_some_and(|snapshot| {
                snapshot.workspace_id.as_deref() == Some(&client.project.read().id)
                    && snapshot.extensions.iter().any(|e| {
                        e.id == extension
                            && e.entries.iter().any(|item| {
                                item.point
                                    == acheflow_extension_api::registration::Point::Permission
                                    && item.id == setting.id
                            })
                    })
            });
        let enabled = value != "false";
        return rsx! {div{class:"extension-setting-toggle",button{class:if enabled{"selected"}else{""},role:"switch","aria-checked":enabled.to_string(),disabled:permission && ((client.busy)() || (client.sync_conflict)()),onclick:move |_|{
            let mut w=client.project.write();let map=if local{&mut w.client_extensions}else{&mut w.extensions};
            map.entry(extension.clone()).or_default().config.insert(setting.id.clone(),(!enabled).to_string());
            drop(w);
            if permission {client.set_extension(extension.clone(),true);}
        },span{class:"extension-function-mark","aria-hidden":"true",if enabled{"✓"}else{"−"}}{tr_text(&setting.label)}}}};
    }
    rsx! {label{class:"field",span{{tr_text(&setting.label)}}input{r#type:"text",value:value.clone(),maxlength:setting.max_length as i64,oninput:move|event|{let mut w=client.project.write();let map=if local{&mut w.client_extensions}else{&mut w.extensions};map.entry(extension.clone()).or_default().config.insert(setting.id.clone(),event.value());}}if !setting.help.is_empty(){p{class:"form-help",{tr_text(&setting.help)}}}}}
}

#[component]
fn ClientIntegrationCard(id: String, name: String) -> Element {
    let mut expanded = use_signal(|| false);
    let mut client = use_context::<ControlClient>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let manifest = &catalog.installed[&id].manifest;
    let device_action = manifest
        .capabilities
        .iter()
        .any(|cap| cap == "device_action");
    let enabled = client
        .project
        .read()
        .client_extensions
        .get(&id)
        .is_some_and(|s| s.enabled);
    let toggle_id = id.clone();
    let key_id = id.clone();
    rsx! {
        section{class:if enabled{"panel extension-card enabled client-integration"}else{"panel extension-card client-integration"},
            div{class:"panel-heading",
                div{class:"extension-identity",h2{{tr_text(&name)}}span{class:"badge",{manifest.version.as_deref().unwrap_or_else(||tr("Unversioned"))}}if enabled{if device_action{span{class:"badge",{tr("Device action")}}}else{crate::client_authorization::AccountSummary{id:id.clone()}}}else{span{class:"badge",{tr("Disabled")}}}}
                div{class:"extension-card-actions",
                if enabled{crate::server_settings::ActionButton{id:format!("client-settings-{id}"),expanded:Some(expanded()),onclick:move |_|expanded.set(!expanded()),if expanded(){{tr("Close settings")}}else if device_action{{tr("Local consent")}}else{{tr("Account & settings")}}}}
                button{class:if enabled{"extension-toggle selected"}else{"extension-toggle"},role:"switch","aria-label":trf("Enable {0} locally for this workspace", &[&name]),"aria-checked":enabled.to_string(),"aria-controls":"client-extension-{id}",
                    onclick:move |_|{client.project.write().client_extensions.entry(toggle_id.clone()).or_default().enabled = !enabled;},
                    onkeydown:move |event|{if event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into()){event.prevent_default();client.project.write().client_extensions.entry(key_id.clone()).or_default().enabled = !enabled;}},
                    if enabled{{tr("Enabled")}}else{{tr("Disabled")}}
                }
            }
            }
            if enabled{div{class:"padded extension-settings",hidden:!expanded(),id:"client-extension-{id}",
                div{class:"extension-fields",for setting in manifest.settings.iter().filter(|s|!s.secret && !s.toggle && !manifest.application_setup.as_ref().is_some_and(|setup|setup.settings.contains(&s.id))).cloned(){ExtensionSetting{key:"{setting.id}",extension:id.clone(),setting,local:true}}}
                div{class:"extension-functions",for setting in manifest.settings.iter().filter(|s|!s.secret && s.toggle).cloned(){ExtensionSetting{key:"{setting.id}",extension:id.clone(),setting,local:true}}}
                if device_action{
                    if expanded(){{local_device(id.clone(),client)}}
                }else{
                    crate::client_authorization::ClientAuthorization{key:"{client.project.read().id}:{id}",id:id.clone(),name:name.clone()}
                }
            }}
        }
    }
}

#[component]
pub(crate) fn EntryPanel(
    entries: Vec<acheflow_extension_api::registration::Entry>,
    values: std::collections::BTreeMap<String, String>,
    config: std::collections::BTreeMap<String, String>,
    busy: bool,
    invoke: EventHandler<acheflow_extension_api::registration::Invocation>,
) -> Element {
    use acheflow_extension_api::registration::Point;
    let mut selected = use_signal(String::new);
    let active = selected();
    rsx! {
        for entry in entries.iter().filter(|e|e.point!=Point::Permission && e.section.as_ref().is_none_or(|s|*s==active)).cloned(){
            button{ key:"{entry.id}", "data-entry":"{entry.id}", class:if active==entry.id{"selected"}else{""},disabled:busy || !entry.allowed(&config),
                onclick:{let item=entry.clone();move |_|{
                    if item.view(){selected.set(item.id.clone());}
                    invoke.call((&item).into())
                }},"{entry.label}" if let Some(value)=values.get(&entry.id){span{class:"badge","{value}"}}}
        }
    }
}

pub(crate) fn money(amount: u64, places: u8) -> String {
    let scale = 10u64.pow(u32::from(places.min(6)));
    if places == 0 {
        amount.to_string()
    } else {
        format!(
            "{}.{:0width$}",
            amount / scale,
            amount % scale,
            width = usize::from(places.min(6))
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn local_device(id: String, client: ControlClient) -> Element {
    let w = client.project.read();
    let identity = crate::server_access::identity().unwrap_or_default();
    let key = format!(
        "{}:{}:{}:{}:{}",
        w.id,
        w.project_id.as_str(),
        w.server_url,
        identity,
        id
    );
    let Ok(path) = crate::workspaces::storage_path() else {
        return rsx! {p{role:"alert",{tr("Execution journal unavailable. Provider actions suspended.")}}};
    };
    rsx! {crate::client_authorization::device::DeviceConsent{key:"{key}",id,journal:path.with_extension("executions")}}
}
#[cfg(target_arch = "wasm32")]
fn local_device(_: String, _: ControlClient) -> Element {
    rsx! {p{class:"form-help",{tr("Local cues require the desktop app.")}}}
}
