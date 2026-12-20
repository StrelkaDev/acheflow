//! Personal moderation uses only the signed-in device, never the selected chat sender.
use super::*;
use acheflow_extension_api::{client_execution::ClientAction, integration::valid_id};

#[component]
pub(crate) fn MessageActions(
    channel: Channel,
    target: ModerationTarget,
    author: String,
) -> Element {
    let client = use_context::<ControlClient>();
    let access = try_consume_context::<server_access::AccessState>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let sessions = use_context::<Signal<Sessions>>();
    let mut expanded = use_signal(|| false);
    let mut selected = use_signal(|| None::<ClientAction>);
    let mut running = use_signal(|| false);
    let mut feedback = use_signal(|| None::<&'static str>);
    let owner = actor(client, access);
    let key = (
        owner.0.clone(),
        owner.1.clone(),
        channel.extension_id.clone(),
    );
    let Some(installed) = catalog.installed.get(&channel.extension_id) else {
        return rsx! {};
    };
    let Some((account, revision)) = sessions.read().get(&key).and_then(|session| {
        Some((
            session.verified_server_account()?.to_owned(),
            session.credential_revision()?,
        ))
    }) else {
        return rsx! {};
    };
    let allowed = |operation: &str| {
        required_permission(operation)
            .is_some_and(|permission| server_access::allows_all(&[P::ChatRead, permission]))
            && installed.manifest.supported_actions.is_some()
            && installed.manifest.allows_action(operation)
            && installed
                .manifest
                .subscriptions
                .iter()
                .any(|s| s == operation)
            && client
                .project
                .read()
                .client_extensions
                .get(&channel.extension_id)
                .is_some_and(|settings| {
                    settings.enabled && settings.config.get(operation).is_some_and(|s| s == "true")
                })
    };
    let delete = allowed("chat.delete") && valid_id(&target.message_id, 256);
    let timeout = allowed("user.timeout") && valid_id(&target.user_id, 128);
    if !delete && !timeout {
        return rsx! {};
    }
    let choice = selected().filter(|action| allowed(action.name()));
    let message = target.message_id.clone();
    let user = target.user_id.clone();
    let label = trf("Moderate {0}", &[&author]);
    rsx! {
        ActionButton {class:"chat-moderate", aria_label:Some(label), expanded:Some(expanded()), disabled:running(),
            onclick:move |_| { expanded.toggle(); selected.set(None); feedback.set(None); },
            {tr("Moderate")}
        }
        if expanded() {
            div {class:"chat-moderation",
                span {class:"form-help",{trf("Act as {0} on {1}", &[&account, &channel.label])}}
                if running() {span {role:"status",{tr("Checking permissions…")}}}
                else if let Some(result)=feedback() {span {role:"status",{tr(result)}}}
                else if let Some(action)=choice {
                    strong {{trf(if matches!(action,ClientAction::DeleteChat{..}) {"Delete the message from {0}?"} else {"Time out {0} for 5 minutes?"}, &[&author])}}
                    ActionButton {class:"danger", onclick:move |_| {
                        if running.peek().to_owned() {return;}
                        let action=action.clone();
                        let operation=action.name();
                        let owner=owner.clone();
                        let key=key.clone();
                        let channel=channel.clone();
                        let account=account.clone();
                        let target=target.clone();
                        let catalog=catalog.clone();
                        running.set(true);
                        spawn(async move {
                            let unchanged=|| {
                                actor(client,access)==owner &&
                                client.project.peek().client_extensions.get(&key.2).is_some_and(|settings|
                                    settings.enabled && settings.config.get(operation).is_some_and(|s|s=="true")) &&
                                sessions.peek().get(&key).is_some_and(|session|
                                    session.verified_server_account()==Some(account.as_str()) && session.credential_revision()==Some(revision))
                            };
                            let result=async {
                                authorize(client,access,&owner,&channel,operation,Some(&target)).await?;
                                if !unchanged(){return Err("Account changed".into());}
                                let mut direct=sessions.peek().get(&key).ok_or("Account changed")?
                                    .direct_action_for(&catalog.installed[&key.2].module,&channel.id,operation)?
                                    .with_stream(channel.stream_id.as_deref())?;
                                direct.prepare(&mut PlatformHttp).await?;
                                direct.execute(&crate::project::new_token(),&action,&mut PlatformHttp,||async {
                                    authorize(client,access,&owner,&channel,operation,Some(&target)).await?;
                                    if !unchanged(){return Err("Account changed".into());}
                                    Ok(())
                                }).await
                            }.await;
                            running.set(false);
                            selected.set(None);
                            feedback.set(Some(match result {
                                Ok(ExecutionOutcome::Sent) => "Action confirmed by the platform.",
                                Ok(ExecutionOutcome::Unknown) => "Result unknown. Check the platform before trying again.",
                                Ok(_) => "The platform declined this action. Check your channel role.",
                                Err(_) => "Action unavailable. Check device permissions, the message and the connected account.",
                            }));
                        });
                    },{tr("Confirm")}}
                    ActionButton {onclick:move |_|selected.set(None),{tr("Cancel")}}
                } else {
                    if delete { ActionButton {class:"chat-delete", onclick:move |_|selected.set(Some(ClientAction::DeleteChat{message_id:message.clone()})),{tr("Delete message")}} }
                    if timeout { ActionButton {class:"chat-timeout", onclick:move |_|selected.set(Some(ClientAction::TimeoutUser{user_id:user.clone(),duration_seconds:300})),{tr("Time out for 5 minutes")}} }
                }
            }
        }
    }
}
