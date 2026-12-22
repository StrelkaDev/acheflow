//! Device accounts send directly; no personal token is submitted to the server.
use super::*;
mod moderation;
use crate::localization::{tr, tr_text};
use crate::{client_authorization::Sessions, server_access};
use acheflow_client::direct_action::PlatformHttp;
use acheflow_extension_api::{client_execution::ExecutionOutcome, integration::Channel};
use acheflow_media_api::{
    access::Permission as P,
    control::{ChatSender, ControlAction, ControlRequest},
    direct_action::{
        AuthorizeDirectAction, DirectActionPermission, ModerationTarget, required_permission,
    },
};
pub(super) use moderation::MessageActions;
#[derive(Clone, PartialEq)]
pub(crate) struct PendingSend {
    id: String,
    channel: String,
    text: String,
    account: String,
    running: bool,
    outcome: ExecutionOutcome,
    error: Option<String>,
}
fn actor(
    client: ControlClient,
    access: Option<server_access::AccessState>,
) -> (String, String, Option<String>) {
    let p = client.project.read();
    (
        p.id.clone(),
        p.server_url.clone(),
        access.and_then(|state| {
            state
                .session
                .peek()
                .as_ref()
                .and_then(|s| serde_json::to_string(s).ok())
        }),
    )
}
fn sender_key(sender: &ChatSender) -> String {
    serde_json::to_string(&sender.sender).expect("chat sender identity is serializable")
}

#[component]
pub(super) fn Composer(
    channels: Vec<Channel>,
    senders: Vec<ChatSender>,
    mut text: Signal<String>,
    #[props(default)] remote_only: Vec<String>,
) -> Element {
    let client = use_context::<ControlClient>();
    let access = try_consume_context::<server_access::AccessState>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let sessions = use_context::<Signal<Sessions>>();
    let ChatDraft {
        mut targets,
        sender: mut selected_sender,
        mut queued,
        personal_pending: mut pending,
        ..
    } = use_context::<ChatDraft>();
    let one = channels.len() == 1;
    let initial = channels.first().map(Channel::key);
    use_effect(use_reactive((&one, &initial), move |(one, initial)| {
        if one
            && targets.read().is_empty()
            && pending.read().is_none()
            && text.read().is_empty()
            && let Some(key) = &initial
        {
            targets.set(vec![key.clone()]);
        }
    }));
    let choice = targets.read().first().cloned().unwrap_or_default();
    let channel = channels.iter().find(|c| c.key() == choice).cloned();
    let can_send_personally = server_access::allows(P::ChatSend) && !remote_only.contains(&choice);
    let can_use_executors = server_access::allows(P::ServerChatSend);
    let mut sender_options = Vec::new();
    if can_send_personally {
        sender_options.push(("personal".to_owned(), tr("This device").to_owned()));
    }
    let selected = selected_sender();
    let selected = if selected.is_empty() && can_send_personally {
        "personal".to_owned()
    } else {
        selected
    };
    let personal = selected == "personal";
    let mut executor = None;
    for sender in senders
        .iter()
        .filter(|sender| can_use_executors && sender.target == choice)
    {
        let key = sender_key(sender);
        if key == selected {
            executor = Some(sender.clone());
        }
        let host = tr(if sender.server_owned {
            "Server account"
        } else {
            "Client executor"
        });
        let label = if sender.sender.route.is_some() {
            let server = sender
                .server_name
                .as_deref()
                .unwrap_or_else(|| tr("Coordinator"));
            format!("{} · {host} · {server}", sender.account_id)
        } else {
            format!("{} · {host}", sender.account_id)
        };
        sender_options.push((key, label));
    }
    let missing_sender = !selected.is_empty() && !personal && executor.is_none();
    let show_sender_picker =
        can_use_executors && (!senders.is_empty() || missing_sender || !can_send_personally);
    if !can_send_personally {
        sender_options.insert(0, (String::new(), tr("Choose a sender").to_owned()));
    }
    if missing_sender {
        sender_options.push((
            selected.clone(),
            tr("Selected sender unavailable").to_owned(),
        ));
    }
    let owner = actor(client, access);
    let account = channel.as_ref().and_then(|channel| {
        sessions
            .read()
            .get(&(
                owner.0.clone(),
                owner.1.clone(),
                channel.extension_id.clone(),
            ))
            .and_then(|s| {
                s.credential_revision()
                    .map(|revision| (s.account_id(), revision))
            })
    });
    let capable = channel.as_ref().is_some_and(|c| {
        catalog
            .installed
            .get(&c.extension_id)
            .is_some_and(|i| i.manifest.allows_action("chat.send"))
    });
    let can_send = pending.read().is_none()
        && if personal {
            can_send_personally && capable && account.is_some()
        } else {
            can_use_executors && executor.is_some() && !(client.busy)()
        };
    let running = pending.read().as_ref().is_some_and(|p| p.running);
    let sender = account
        .as_ref()
        .map(|a| a.0.clone())
        .unwrap_or_else(|| "Not connected on this device".into());
    let send_catalog = catalog.clone();
    rsx! {div{class:"chat-compose personal-chat-compose",
        if show_sender_picker {
            crate::extension_panel::KeyedPanelSelect {
                label:tr("Sender").to_owned(), value:selected, options:sender_options,
                disabled_options:if missing_sender {vec![selected_sender()]} else {vec![]},
                onselect:move |value:String| {
                    if !running {
                        selected_sender.set(value);
                        queued.set(false);
                    }
                },
            }
        }
        if personal || !show_sender_picker && can_send_personally {
            div{class:"chat-sender row",span{{tr("Send from this device:")}}strong{"{sender}"}}
        }
        div{class:"chat-targets",role:"group","aria-label":tr("Send message to"),
            for channel in &channels {
                {
                    let key=channel.key();
                    let selected=key==choice;
                    let label=channel.label.clone();
                    let (path,_)=chat_brand(&catalog,&channel.extension_id);
                    rsx! {ActionButton {
                        key:"{key}",
                        class:if selected {"chat-target selected"} else {"chat-target"},
                        pressed:selected, aria_label:label.clone(), disabled:running,
                        onclick:move |_|{targets.set(vec![key.clone()]);queued.set(false);},
                        ChatIcon {path}
                        span {class:"chat-target-label","aria-hidden":"true","{label}"}
                    }}
                }
            }
        }
        if channel.is_none() && !choice.is_empty(){p{class:"field-error",{tr("The selected channel disconnected. Choose a connected channel; the draft will not be redirected automatically.")}}}
        if personal && account.is_none(){p{class:"form-help",{tr("Connect your account in Extensions → Client on this device. The server account is independent.")}}}
        if missing_sender {p{class:"field-error",{tr("The selected sender is unavailable. Choose a sender to continue.")}}}
        if !server_access::allows(P::ChatSend) && !can_use_executors {p{class:"form-help",{tr("This device has read-only chat access.")}}}
        if queued() {p{class:"form-help",role:"status",{tr("Message queued for the selected sender.")}}}
        div{class:"chat-compose-input",input{"aria-label":tr("Message"),placeholder:tr("Write a message…"),disabled:!can_send,maxlength:8192,value:"{text}",oninput:move|e|{text.set(e.value());queued.set(false);}}
            ActionButton{id:"personal-chat-send",class:"primary",disabled:!can_send||text().trim().is_empty(),onclick:move|_|{
                if pending.peek().is_some(){return;}
                if let Some(executor) = &executor {
                    queued.set(false);
                    queue_as(client, access, executor.clone(), text, pending, queued);
                    return;
                }
                if !personal || !server_access::allows(P::ChatSend){return;}
                let Some(channel)=channel.clone() else{return;};let Some((account,revision))=account.clone() else{return;};
                let Some(installed)=send_catalog.installed.get(&channel.extension_id) else{return;};
                let current=actor(client,access);let key=(current.0.clone(),current.1.clone(),channel.extension_id.clone());
                let prepared=sessions.peek().get(&key).ok_or_else(||"Reconnect this device's account.".to_owned()).and_then(|session|session.direct_action(&installed.module,&channel.id)).and_then(|action|action.with_stream(channel.stream_id.as_deref()));
                let request=PendingSend{id:crate::project::new_token(),channel:channel.key(),text:text.peek().clone(),account:account.clone(),running:true,outcome:ExecutionOutcome::Unknown,error:None};
                pending.set(Some(request.clone()));
                crate::moderation::spawn_chat(async move{
                    let result=async{
                        authorize(client,access,&current,&channel,"chat.send",None).await?;
                        let mut action=prepared?;
                        action.prepare(&mut PlatformHttp).await?;
                        action.send(&request.id,&request.text,&mut PlatformHttp,||async{
                            if actor(client,access)!=current{return Err("Workspace or signed-in device changed.".into());}
                            let unchanged=sessions.peek().get(&key).is_some_and(|s|s.account_id()==account&&s.credential_revision()==Some(revision));
                            if !unchanged{return Err("The device account changed before sending.".into());}
                            authorize(client,access,&current,&channel,"chat.send",None).await
                        }).await
                    }.await;
                    if actor(client,access)!=current||!pending.peek().as_ref().is_some_and(|p|p.id==request.id){return;}
                    match result {
                        Ok(ExecutionOutcome::Sent)=>{text.set(String::new());pending.set(None);},
                        Ok(outcome)=>{let mut next=request;next.running=false;next.outcome=outcome;pending.set(Some(next));},
                        Err(error)=>{let mut next=request;next.running=false;next.outcome=ExecutionOutcome::Rejected;next.error=Some(error);pending.set(Some(next));},
                    }
                });
            },{tr("Send")}}
        }
        if let Some(last)=pending(){
            p{class:if last.error.is_some(){"field-error"}else{"form-help"},role:"status",
                if last.running{{tr(if personal {"Checking this device's account and sending…"} else {"Submitting to the selected sender…"})}}
                else if last.outcome==ExecutionOutcome::Unknown{{tr("Delivery is uncertain. Check the platform before sending again; this request will not be repeated.")}}
                else if let Some(ref message)=last.error{{tr_text(message)}}
                else{{tr("Not sent. Check this account's platform permissions and reconnect if necessary.")}}
            }
            ActionButton{id:"personal-chat-new",disabled:last.running,onclick:move|_|pending.set(None),{tr("New message")}}
        }
    }}
}
fn queue_as(
    client: ControlClient,
    access: Option<server_access::AccessState>,
    sender: ChatSender,
    mut text: Signal<String>,
    mut pending: Signal<Option<PendingSend>>,
    mut queued: Signal<bool>,
) {
    if !server_access::allows(P::ServerChatSend) || pending.peek().is_some() || *client.busy.peek()
    {
        return;
    }
    let current = actor(client, access);
    let workspace = client.project.peek().clone();
    let Some(revision) = client
        .state
        .peek()
        .as_ref()
        .filter(|state| {
            state.workspace_id.as_deref() == Some(workspace.id.as_str())
                && state.chat_senders.contains(&sender)
        })
        .map(|state| state.revision)
    else {
        return;
    };
    let request_id = format!(
        "{}:{}",
        crate::control_client::timestamp(),
        crate::project::new_token()
    );
    let send = PendingSend {
        id: request_id.clone(),
        channel: sender.target.clone(),
        account: sender.account_id,
        text: text.peek().clone(),
        running: true,
        outcome: ExecutionOutcome::Unknown,
        error: None,
    };
    let request = ControlRequest {
        project_id: workspace.project_id.clone(),
        workspace_id: workspace.id.clone(),
        request_id,
        expected_revision: revision,
        action: ControlAction::SendChatAs {
            target: sender.target,
            sender: sender.sender,
            text: send.text.clone(),
        },
    };
    pending.set(Some(send.clone()));
    crate::moderation::spawn_chat(async move {
        let result = submit_registered(&workspace, &request).await;
        if actor(client, access) != current
            || !pending.peek().as_ref().is_some_and(|p| p.id == send.id)
        {
            return;
        }
        match result {
            Ok(()) => {
                text.set(String::new());
                pending.set(None);
                queued.set(true);
            }
            Err((outcome, error)) => {
                pending.set(Some(PendingSend {
                    running: false,
                    outcome,
                    error: Some(error),
                    ..send
                }));
            }
        }
    });
}

async fn submit_registered(
    workspace: &crate::project::Workspace,
    request: &ControlRequest,
) -> Result<(), (ExecutionOutcome, String)> {
    let rejected = |message| (ExecutionOutcome::Rejected, message);
    let uncertain = || {
        (
            ExecutionOutcome::Unknown,
            "Could not confirm submission to the selected sender.".into(),
        )
    };
    crate::moderation::recheck().await.map_err(rejected)?;
    let endpoint =
        crate::moderation::server_url(workspace, "/api/control/commands").map_err(rejected)?;
    let response = server_access::request(reqwest::Method::POST, &endpoint)
        .map_err(rejected)?
        .json(request)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| uncertain())?;
    if response.status().is_success() {
        return Ok(());
    }
    if !response.status().is_client_error() {
        return Err(uncertain());
    }
    let message = server_access::decode::<serde_json::Value>(response)
        .await
        .err()
        .unwrap_or_else(|| "Interaction command failed".into());
    Err(rejected(message))
}
async fn authorize(
    client: ControlClient,
    access: Option<server_access::AccessState>,
    owner: &(String, String, Option<String>),
    channel: &Channel,
    operation: &str,
    target: Option<&ModerationTarget>,
) -> Result<(), String> {
    crate::moderation::recheck().await?;
    let required = required_permission(operation).ok_or("Unsupported direct action.")?;
    if &actor(client, access) != owner
        || !access.is_some_and(|a| {
            a.session.peek().as_ref().is_some_and(|s| {
                s.device.permissions.contains(&required)
                    && (target.is_none() || s.device.permissions.contains(&P::ChatRead))
            })
        })
    {
        return Err("This device is no longer allowed to send here.".into());
    }
    let endpoint =
        crate::moderation::server_url(&client.project.peek(), "/api/access/actions/authorize")?;
    let started = web_time::Instant::now();
    let response = server_access::request(reqwest::Method::POST, &endpoint)?
        .json(&AuthorizeDirectAction {
            workspace_id: owner.0.clone(),
            provider: channel.extension_id.clone(),
            channel_id: channel.id.clone(),
            stream_id: channel.stream_id.clone(),
            operation: operation.into(),
            target: target.cloned(),
        })
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| "The server could not confirm sending permission.")?;
    let permission = server_access::decode::<DirectActionPermission>(response).await?;
    let lifetime = permission
        .valid_until_ms
        .saturating_sub(permission.server_time_ms)
        .min(5000);
    let authenticated = access.and_then(|state| state.session.peek().clone());
    if !authenticated.is_some_and(|s| {
        s.server_id == permission.server_id
            && s.user.id == permission.user_id
            && s.device.id == permission.device_id
    }) || &actor(client, access) != owner
        || permission.moderation != target.map(|t| (operation.to_owned(), t.clone()))
        || permission.workspace_id != owner.0
        || permission.provider != channel.extension_id
        || permission.channel_id != channel.id
        || permission.stream_id != channel.stream_id
        || started.elapsed().as_millis() >= u128::from(lifetime)
    {
        return Err("Sending permission changed or expired before dispatch.".into());
    }
    Ok(())
}
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
