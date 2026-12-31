//! Save an independently authorized server account; device accounts stay separate.
use super::*;
use crate::localization::{tr, tr_text, trf};
use crate::{server_access, server_settings::ActionButton};
use acheflow_extension_api::integration::ServerChannel;
use acheflow_media_api::{
    access::Permission as P, server_provider::*, server_workspace::WorkspaceState,
};

#[component]
pub(super) fn ServerAccount(
    id: String,
    #[props(default)] on_saved: Callback<()>,
    #[props(default = true)] offer_authorization: bool,
    #[props(default = rsx! {})] live_settings: Element,
) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    let sessions = use_context::<Signal<Sessions>>();
    let mut channel = use_signal(|| None::<String>);
    let mut trusted = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut error = use_signal(String::new);
    let scope = use_memo({
        let id = id.clone();
        move || {
            let project = client.project.read();
            (
                project.id.clone(),
                project.server_url.clone(),
                project
                    .client_extensions
                    .get(&id)
                    .map(|s| s.config.clone())
                    .unwrap_or_default(),
                server_access::identity(),
            )
        }
    });
    use_effect(move || {
        let _ = scope();
        trusted.set(false);
        channel.set(None);
        message.set(String::new());
        error.set(String::new());
        busy.set(false);
    });
    let permitted = server_access::allows(P::ExtensionsConfigure);
    let can_execute = server_access::allows(P::ExtensionsRun);
    let owner = scope();
    let key = (owner.0.clone(), owner.1.clone(), id.clone());
    let catalog = try_consume_context::<Rc<ClientCatalog>>();
    let manifest = catalog
        .as_ref()
        .and_then(|catalog| catalog.installed.get(&id))
        .map(|installed| &installed.manifest);
    let selection =
        manifest.map_or_else(ServerChannel::default, |manifest| manifest.server_channel());
    let channel_setting = selection
        .setting_id()
        .and_then(|id| manifest?.settings.iter().find(|setting| setting.id == id));
    let target_hint = manifest
        .and_then(|manifest| manifest.chat_presentation.as_ref())
        .map_or_else(String::new, |presentation| {
            tr_text(&presentation.server_channel_hint)
        });
    let label = channel_setting.map_or_else(
        || tr("Shared chat channel ID").to_owned(),
        |setting| tr_text(&setting.label),
    );
    let help = channel_setting.map_or_else(
        || tr("Use the exact channel ID shown by the extension.").to_owned(),
        |setting| tr_text(&setting.help),
    );
    let authorized = sessions.read().get(&key).and_then(|session| {
        Some((
            session.verified_server_account()?.to_owned(),
            session.server_channel_id().map(str::to_owned),
        ))
    });
    let binding = client.project.read().server_integrations.get(&id).cloned();
    let default_channel = binding
        .as_ref()
        .filter(|binding| {
            authorized
                .as_ref()
                .is_some_and(|(account, _)| account == &binding.account_id)
        })
        .map(|binding| binding.channel_id.clone())
        .or_else(|| {
            selection
                .setting_id()
                .and_then(|id| owner.2.get(id).cloned())
        })
        .unwrap_or_default();
    let auto_channel = matches!(&selection, ServerChannel::Authorized { .. });
    let change_monitored_channel = !matches!(
        &selection,
        ServerChannel::Authorized {
            allow_override: false
        }
    );
    let channel_override = matches!(
        &selection,
        ServerChannel::Authorized {
            allow_override: true
        }
    );
    let owned_channel = authorized
        .as_ref()
        .and_then(|(_, channel)| channel.as_deref())
        .unwrap_or_default();
    let default_channel = if channel_override && default_channel == owned_channel {
        String::new()
    } else {
        default_channel
    };
    let selected = match &selection {
        ServerChannel::Authorized {
            allow_override: false,
        } => owned_channel.to_owned(),
        _ => channel.read().clone().unwrap_or(default_channel),
    };
    let has_owned_channel = !owned_channel.is_empty();
    let current = binding.map(|binding| {
        let override_for = |channel_id: &str| {
            if channel_override && binding.authorized_channel_id.as_deref() == Some(channel_id) {
                String::new()
            } else {
                channel_id.to_owned()
            }
        };
        let saved_target = override_for(&binding.channel_id);
        let target = channel
            .read()
            .clone()
            .unwrap_or_else(|| saved_target.clone());
        let needs_lookup = !target.trim().is_empty()
            && manifest
                .and_then(|m| m.target_channel_lookup())
                .is_some_and(|lookup| !lookup.is_channel_id(target.trim()));
        let target_change = (change_monitored_channel
            && can_execute
            && (target.trim() != saved_target || needs_lookup))
            .then(|| target.trim().to_owned());
        (binding, target, target_change)
    });
    let storage_unavailable = super::server_settings::provider_state(client, &id).as_deref()
        == Some("storage_unavailable");
    let channels: Vec<_> = client
        .state
        .read()
        .as_ref()
        .map(|s| {
            s.channels
                .iter()
                .filter(|c| c.extension_id == id)
                .map(|c| (c.id.clone(), c.label.clone()))
                .collect()
        })
        .unwrap_or_default();
    let connect = {
        let id = id.clone();
        let selected = selected.trim().to_owned();
        move |_: ()| {
            if *busy.peek() || !*trusted.peek() {
                return;
            }
            let actor = scope();
            let source = sessions
                .peek()
                .get(&(actor.0.clone(), actor.1.clone(), id.clone()))
                .and_then(|s| s.credential_revision());
            let credentials = sessions
                .peek()
                .get(&(actor.0.clone(), actor.1.clone(), id.clone()))
                .ok_or("Authorize an account first.")
                .and_then(|s| {
                    s.server_credentials(&actor.0)
                        .map_err(|_| "Finish account authorization first.")
                });
            let credentials = match credentials {
                Ok(value) => value,
                Err(e) => {
                    error.set(e.into());
                    return;
                }
            };
            let target = crate::media::server_url(&client.project.peek(), "/api/access");
            let selected = selected.clone();
            let mut config = actor.2.clone();
            selection.apply_setting(&selected, &mut config);
            let id = id.clone();
            busy.set(true);
            error.set(String::new());
            message.set(String::new());
            spawn(async move {
                let result = async {
                let target = target?;
                require_secure(&target)?;
                let workspace_url = target.trim_end_matches("/access").to_owned()+"/workspace";
                let workspace = server_access::get::<WorkspaceState>(&workspace_url).await?;
                if workspace.summary.as_ref().map(|w| &w.id) != Some(&actor.0) { return Err("Open the shared server workspace first.".into()); }
                if *scope.peek() != actor || sessions.peek().get(&(actor.0.clone(),actor.1.clone(),id.clone())).and_then(|s|s.credential_revision()) != source { return Err("The account or server changed. Try again.".into()); }
                server_access::decode::<ServerAccountConnected>(server_access::request(reqwest::Method::POST,&format!("{target}/server-accounts/{id}"))?
                    .json(&ConnectServerAccount { workspace_id:actor.0.clone(),expected_revision:workspace.revision,trust_server:true,expected_account:credentials.account_id,channel_id:selected,config,credentials:credentials.secrets })
                    .timeout(std::time::Duration::from_secs(40)).send().await.map_err(|_| "Connection could not finish. Check the server integration status before retrying.")?).await
            }.await;
                if *scope.peek() != actor {
                    return;
                }
                match result {
                    Ok(connected) => {
                        let mut client = client;
                        client
                            .project
                            .write()
                            .server_integrations
                            .insert(id.clone(), connected.binding);
                        trusted.set(false);
                        on_saved.call(());
                        message.set("Server account saved. Shared chat collection starts independently of video output.".into());
                    }
                    Err(e) => error.set(e),
                }
                busy.set(false);
            });
        }
    };
    let configure = Callback::new({
        let id = id.clone();
        move |(enabled, saved_config, channel_id): (
            bool,
            Option<BTreeMap<String, String>>,
            Option<String>,
        )| {
            if *busy.peek() {
                return;
            }
            let actor = scope();
            let id = id.clone();
            busy.set(true);
            error.set(String::new());
            spawn(async move {
                let result = async {
                    let base = crate::media::server_url(&client.project.peek(), "/api/access")?;
                    require_secure(&base)?;
                    let workspace = server_access::get::<WorkspaceState>(
                        &(base.trim_end_matches("/access").to_owned() + "/workspace"),
                    )
                    .await?;
                    if *scope.peek() != actor {
                        return Err("Server settings changed.".into());
                    }
                    server_access::decode::<ServerAccountConnected>(
                        server_access::request(
                            reqwest::Method::PUT,
                            &format!("{base}/server-accounts/{id}"),
                        )?
                        .json(&ConfigureServerIntegration {
                            workspace_id: actor.0.clone(),
                            expected_revision: workspace.revision,
                            enabled,
                            channel_id,
                            config: saved_config.clone().unwrap_or_else(|| actor.2.clone()),
                        })
                        .timeout(std::time::Duration::from_secs(15))
                        .send()
                        .await
                        .map_err(|_| "Cannot update server integration.")?,
                    )
                    .await
                }
                .await;
                if *scope.peek() != actor {
                    return;
                }
                match result {
                    Ok(connected) => {
                        let mut client = client;
                        client
                            .project
                            .write()
                            .server_integrations
                            .insert(id, connected.binding);
                        message.set(if saved_config.is_some() {
                            "Retry requested. Check the server account status.".into()
                        } else {
                            "Server integration settings saved.".into()
                        });
                    }
                    Err(reason) => error.set(reason),
                }
                busy.set(false);
            });
        }
    });
    let disconnect = {
        let id = id.clone();
        move |_: ()| {
            if *busy.peek() {
                return;
            }
            let actor = scope();
            let target = crate::media::server_url(&client.project.peek(), "/api/access");
            let id = id.clone();
            busy.set(true);
            error.set(String::new());
            message.set(String::new());
            spawn(async move {
                let result = async {
                let target = target?; require_secure(&target)?;
                let workspace = server_access::get::<WorkspaceState>(&(target.trim_end_matches("/access").to_owned()+"/workspace")).await?;
                if *scope.peek() != actor || workspace.summary.as_ref().map(|w|&w.id)!=Some(&actor.0) { return Err("The workspace changed. Try again.".into()); }
                let response = server_access::request(reqwest::Method::DELETE,&format!("{target}/server-accounts/{id}"))?
                    .json(&DisconnectServerAccount { workspace_id:actor.0.clone(),expected_revision:workspace.revision })
                    .timeout(std::time::Duration::from_secs(15)).send().await.map_err(|_| "Cannot disconnect the server account.")?;
                if !response.status().is_success() { return Err("Cannot disconnect the server account. Check its status before retrying.".into()); }
                Ok::<_,String>(())
            }.await;
                if *scope.peek() != actor {
                    return;
                }
                match result {
                    Ok(()) => message.set("Server credentials removed.".into()),
                    Err(e) => error.set(e),
                }
                busy.set(false);
            });
        }
    };
    if !permitted {
        return rsx! {};
    }
    rsx! {section {class:"server-account-connect",
        if offer_authorization {
            if authorized.is_some() {
                section {class:"server-setup-step server-account-finish",
                    h3 {{tr("2. Channel to monitor")}}
                    if channel_override {
                        label {class:"field",span {{tr(if has_owned_channel {"Other channel (optional)"} else {"Channel ID"})}}
                            input {r#type:"text",maxlength:128,value:selected.clone(),disabled:busy(),oninput:move|event|channel.set(Some(event.value()))}
                        }
                        if has_owned_channel {
                            p {class:"form-help",{tr("Leave blank to follow the bot’s channel.")}}
                        } else {
                            p {class:"form-help",{tr("This account has no available channel. Enter the channel the bot should follow.")}}
                        }
                        if !target_hint.is_empty() {p {class:"form-help","{target_hint}"}}
                    } else if auto_channel {
                        if selected.is_empty() {
                            p {class:"field-error",role:"alert",{tr("The platform did not return the authorized channel.")}}
                        } else {
                            p {class:"form-help",{tr("The authorized channel was selected automatically.")}}
                        }
                    } else {
                        label {class:"field",span {"{label}"}
                            input {r#type:"text",maxlength:128,value:selected.clone(),disabled:busy(),oninput:move|event|channel.set(Some(event.value()))}
                        }
                        if !help.is_empty() {p {class:"form-help","{help}"}}
                        if !channels.is_empty() {div {class:"row",for (value,label) in channels {
                            ActionButton {class:"access-text-button",disabled:busy(),onclick:move |_|channel.set(Some(value.clone())),"{label}"}
                        }}}
                    }
                    p {class:"form-help",{tr("The server will store the credentials needed to collect chat and renew the connection.")}}
                    ActionButton {id:"server-account-trust",class:if trusted(){"access-permission selected"}else{"access-permission"},pressed:Some(trusted()),disabled:busy(),onclick:move |_|trusted.toggle(),span {class:"access-check",if trusted(){"✓"}}span {{tr("I trust this server to store and use this account.")}}}
                    ActionButton {id:"server-account-submit",class:"primary",disabled:busy() || !can_execute || !trusted() || (selected.trim().is_empty() && (!channel_override || !has_owned_channel)),onclick:connect,if busy(){{tr("Checking account…")}}else{{tr("Connect account to server")}}}
                }
            } else {
                section {class:"server-setup-step",
                    h3 {{tr("2. Channel to monitor")}}
                    p {class:"form-help",{tr("Sign in to the bot account to choose a channel.")}}
                }
            }
        }
        if let Some((binding, target, target_change)) = current && !offer_authorization {
            section {class:"server-setup-step server-account-current",
                h3 {{tr("2. Channel to monitor")}}
                if change_monitored_channel && can_execute {
                    p {class:"form-help",{trf("Monitored channel: {0}", &[&binding.channel_id])}}
                    label {class:"field",span {{tr(if channel_override {"Other channel (optional)"} else {"Monitored channel ID"})}}
                        input {r#type:"text",maxlength:128,value:target,disabled:busy(),oninput:move|event|channel.set(Some(event.value()))}
                    }
                    if channel_override {
                        p {class:"form-help",{tr("Leave blank to follow the bot’s channel.")}}
                        if !target_hint.is_empty() {p {class:"form-help","{target_hint}"}}
                    }
                } else {
                    p {class:"form-help",{trf("Monitored channel: {0}", &[&binding.channel_id])}}
                }
                {live_settings}
                div{class:"extension-action-row",
                    if storage_unavailable && binding.enabled && can_execute {
                        ActionButton {class:"primary",disabled:busy(),onclick:{
                            let config = binding.config.clone();
                            move |_| configure.call((true, Some(config.clone()), None))
                        },{tr("Retry saved account")}}
                    }
                    ActionButton {class:if storage_unavailable {"access-text-button"}else{"primary"},
                        disabled:busy() || (!channel_override && target_change.as_ref().is_some_and(|id| id.is_empty())),
                        onclick:move |_|configure.call((binding.enabled,None,target_change.clone())),{tr("Save settings")}}
                    ActionButton {disabled:busy()||!can_execute,onclick:move |_|configure.call((!binding.enabled,None,None)),if binding.enabled{{tr("Stop collecting")}}else{{tr("Start collecting")}}}
                    ActionButton {class:"access-text-button",disabled:busy()||!can_execute,onclick:disconnect,{tr("Disconnect server account")}}
                }
            }
        }
        if !message.read().is_empty() {p {class:"form-help",role:"status",{tr_text(message())}}}
        if !error.read().is_empty() {p {class:"field-error",role:"alert",{tr_text(error())}}}
    }}
}
pub(super) fn require_secure(endpoint: &str) -> Result<(), String> {
    let url = url::Url::parse(endpoint).map_err(|_| "Invalid server address.")?;
    if url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        Ok(())
    } else {
        Err("Use trusted HTTPS before sending account credentials to a remote server.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::require_secure;
    #[test]
    fn credentials_require_https_except_loopback_development() {
        for address in [
            "https://studio.example/api/access",
            "http://localhost:21295/api/access",
            "http://127.0.0.1:21295/api/access",
            "http://[::1]:21295/api/access",
        ] {
            assert!(require_secure(address).is_ok(), "{address}");
        }
        for address in [
            "http://192.0.2.1:21295/api/access",
            "http://studio.example/api/access",
            "file:///studio",
            "garbage",
        ] {
            assert!(require_secure(address).is_err(), "{address}");
        }
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use acheflow_media_api::access::{Device, Session, User};
    use blitz_dom::{Document, DocumentConfig};
    use dioxus_native::DioxusDocument;
    use std::{cell::Cell, rc::Rc};
    #[derive(Default)]
    struct Harness {
        access: Cell<Option<server_access::AccessState>>,
        bound: bool,
        signed_out: bool,
        russian: bool,
    }
    fn app() -> Element {
        let harness = use_context::<Rc<Harness>>();
        let language = if harness.russian {
            crate::localization::Language::Ru
        } else {
            crate::localization::Language::En
        };
        let language = use_memo(move || language);
        use_context_provider(|| language);
        let project = use_signal(|| {
            let mut p = crate::project::Workspace {
                id: "workspace".into(),
                server_url: "https://studio.example".into(),
                ..Default::default()
            };
            p.client_extensions
                .entry("vklive".into())
                .or_default()
                .enabled = true;
            if harness.bound {
                p.server_integrations.insert(
                    "vklive".into(),
                    ServerIntegration {
                        account_id: "123".into(),
                        channel_id: "saved-channel".into(),
                        authorized_channel_id: None,
                        ..Default::default()
                    },
                );
            }
            p
        });
        let access = server_access::AccessState {
            session: use_signal(|| {
                Some(Session {
                    project_id: Default::default(),
                    server_id: "server".into(),
                    user: User {
                        id: "user".into(),
                        name: "Participant".into(),
                    },
                    device: Device {
                        id: "device".into(),
                        user_id: "user".into(),
                        name: "Desktop".into(),
                        permissions: P::ALL.into(),
                        expires_at_ms: u64::MAX,
                    },
                })
            }),
            error: use_signal(String::new),
        };
        use_context_provider(|| access);
        harness.access.set(Some(access));
        let client = crate::control_client::ControlClient {
            project,
            state: use_signal(|| {
                Some(acheflow_media_api::control::ControlSnapshot {
                    channels: vec![acheflow_extension_api::integration::Channel {
                        stream_id: None,
                        player_url: None,
                        extension_id: "vklive".into(),
                        id: "channel".into(),
                        label: "Fixture channel".into(),
                        capabilities: vec!["chat.read".into()],
                        constraints: Default::default(),
                    }],
                    ..Default::default()
                })
            }),
            error: use_signal(|| None),
            connection: use_signal(|| None),
            extension_errors: use_signal(Default::default),
            busy: use_signal(|| false),
            sync_conflict: use_signal(|| false),
            request_generation: use_signal(|| 0),
        };
        use_context_provider(|| client);
        let catalog = use_context_provider(|| {
            Rc::new(ClientCatalog::discover_server_at(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions"),
            ))
        });
        let sessions: Signal<Sessions> = use_signal(|| {
            if harness.signed_out {
                return Sessions::new();
            }
            let installed = &catalog.installed["vklive"];
            let mut session = LocalSession::new_server_authorization(
                installed.manifest.clone(),
                &installed.module,
                BTreeMap::new(),
            )
            .unwrap();
            session.bind_workspace("workspace").unwrap();
            session
                .set_secret("access_token", "synthetic-secret-must-never-render".into())
                .unwrap();
            session
                .step(
                    json!({"type":"local_server_authorize"}),
                    &json!({"browser":false}),
                    1,
                )
                .unwrap();
            session.step(json!({"type":"local_http","id":"auth:validate","status":200,"payload":{"data":{"user":{"id":123},"channel":{"url":"bot-channel"}}}}),&json!({"browser":false}),2).unwrap();
            BTreeMap::from([(
                (
                    "workspace".into(),
                    "https://studio.example".into(),
                    "vklive".into(),
                ),
                session,
            )])
        });
        use_context_provider(|| sessions);
        if harness.russian && harness.signed_out {
            rsx! {ClientAuthorization {id:"vklive", name:"VK Video Live", server:true}}
        } else {
            rsx! {ServerAccount {id:"vklive"}}
        }
    }
    fn settle(doc: &mut DioxusDocument) {
        for _ in 0..40 {
            if !doc.poll(None) {
                doc.inner.borrow_mut().resolve(0.);
                return;
            }
        }
        panic!("account UI did not settle");
    }
    fn activate(doc: &mut DioxusDocument, selector: &str) {
        use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
        let id = doc
            .inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .unwrap();
        doc.inner.borrow_mut().set_focus_to(id);
        let mut event = BlitzKeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: Code::Enter,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        doc.handle_ui_event(UiEvent::KeyDown(event.clone()));
        event.state = KeyState::Released;
        doc.handle_ui_event(UiEvent::KeyUp(event));
        settle(doc);
    }
    #[tokio::test]
    async fn signed_out_card_shows_the_sign_in_hint_without_save_controls() {
        let harness = Rc::new(Harness {
            signed_out: true,
            ..Default::default()
        });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        let document = doc.inner.borrow();
        assert!(
            document
                .query_selector("#server-account-submit")
                .unwrap()
                .is_none()
        );
        assert!(
            document
                .root_element()
                .outer_html()
                .contains("Sign in to the bot account to choose a channel.")
        );
    }

    #[tokio::test]
    async fn both_setup_steps_and_the_channel_hints_render_in_russian() {
        for signed_out in [true, false] {
            let harness = Rc::new(Harness {
                signed_out,
                russian: true,
                ..Default::default()
            });
            let mut doc = DioxusDocument::new(
                VirtualDom::new(app).with_root_context(harness),
                DocumentConfig::default(),
            );
            doc.initial_build();
            settle(&mut doc);
            let dom = doc.inner.borrow();
            let text = dom.root_element().outer_html();
            assert!(text.contains("2. Канал для наблюдения"));
            if signed_out {
                assert!(text.contains("1. Аккаунт бота"));
                assert!(text.contains("Войдите в аккаунт бота, чтобы выбрать канал."));
                assert!(
                    dom.query_selector("#server-account-submit")
                        .unwrap()
                        .is_none()
                );
            } else {
                assert!(text.contains("Оставьте поле пустым, чтобы следить за каналом бота."));
                assert!(text.contains(
                    "Укажите часть адреса канала VK Видео Live после последней косой черты."
                ));
                assert!(text.contains("Подключить аккаунт к серверу"));
            }
        }
    }

    #[tokio::test]
    async fn reauthorization_prefills_the_existing_channel_but_still_requires_trust() {
        let harness = Rc::new(Harness {
            bound: true,
            ..Default::default()
        });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        let matches = |doc: &DioxusDocument, selector| {
            doc.inner
                .borrow()
                .query_selector(selector)
                .unwrap()
                .is_some()
        };
        assert!(matches(&doc, "input[value='saved-channel']"));
        assert!(matches(&doc, "#server-account-submit[disabled]"));
        activate(&mut doc, "#server-account-trust");
        assert!(matches(&doc, "#server-account-submit:not([disabled])"));
    }

    #[tokio::test]
    async fn authorized_channel_is_the_default_and_still_requires_explicit_trust() {
        let harness = Rc::new(Harness::default());
        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        assert!(
            doc.inner
                .borrow()
                .root_element()
                .outer_html()
                .contains("2. Channel to monitor")
        );
        assert!(
            doc.inner
                .borrow()
                .query_selector("#server-account-submit[disabled]")
                .unwrap()
                .is_some()
        );
        assert!(
            doc.inner
                .borrow()
                .query_selector(".server-account-finish input[value='']")
                .unwrap()
                .is_some()
        );
        assert!(
            doc.inner
                .borrow()
                .query_selector("#server-account-submit[disabled]")
                .unwrap()
                .is_some()
        );
        activate(&mut doc, "#server-account-trust");
        assert!(
            doc.inner
                .borrow()
                .query_selector("#server-account-submit[disabled]")
                .unwrap()
                .is_none()
        );
        assert!(
            !doc.inner
                .borrow()
                .root_element()
                .outer_html()
                .contains("synthetic-secret-must-never-render")
        );
        let mut access = harness.access.get().unwrap();
        access
            .session
            .write()
            .as_mut()
            .unwrap()
            .device
            .permissions
            .clear();
        settle(&mut doc);
        assert!(
            doc.inner
                .borrow()
                .query_selector(".server-account-connect")
                .unwrap()
                .is_none()
        );
    }
}
