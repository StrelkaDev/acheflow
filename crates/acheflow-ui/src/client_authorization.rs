//! Host-rendered local guest panels. All account logic is executed by the extension.
pub(crate) mod legacy_accounts;
mod server_account;
pub(crate) mod server_settings;
use crate::localization::{tr, tr_text, trf};
use acheflow_client::{catalog::ClientCatalog, local::LocalSession};
use acheflow_extension_api::{ExtensionPanel, PanelWidget};
use dioxus_core::Task;
use dioxus_native::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
type ConfigDrafts = BTreeMap<(String, String, String), BTreeMap<String, String>>;
#[derive(Clone, Copy)]
pub(crate) struct ServerDrafts(pub Signal<ConfigDrafts>);
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
struct BrowserRoute(Signal<bool>);
pub(crate) type Sessions = BTreeMap<(String, String, String), LocalSession>;
fn session_key(owner: &Owner, extension: &str) -> (String, String, String) {
    (owner.0.clone(), owner.1.clone(), extension.into())
}
pub(crate) fn provide_accounts(project: Signal<crate::project::Workspace>) {
    #[cfg(target_arch = "wasm32")]
    {
        let route = use_signal(browser::load_route);
        use_context_provider(|| BrowserRoute(route));
    }
    let mut sessions = use_signal(Sessions::new);
    use_context_provider(|| sessions);
    let mut server_drafts = use_signal(ConfigDrafts::new);
    use_context_provider(|| ServerDrafts(server_drafts));
    use_effect(move || {
        let project = project.read();
        server_drafts
            .write()
            .retain(|(owner, server, _), _| owner == &project.id && server == &project.server_url);
        sessions.write().retain(|(owner, server, id), _| {
            owner == &project.id
                && server == &project.server_url
                && project.client_extensions.get(id).is_some_and(|s| s.enabled)
        });
    });
}
fn now() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}
fn environment() -> Value {
    #[cfg(not(target_arch = "wasm32"))]
    {
        json!({"browser":false,"callback_uri":"","app_callback_uri":"https://app.acheflow.com/callback/"})
    }
    #[cfg(target_arch = "wasm32")]
    {
        let callback = web_sys::window()
            .and_then(|w| w.location().href().ok())
            .and_then(|href| url::Url::parse(&href).ok())
            .and_then(|url| url.join("oauth-callback.html").ok())
            .map(|url| url.to_string())
            .unwrap_or_default();
        let origin = web_sys::window()
            .and_then(|w| w.location().origin().ok())
            .unwrap_or_default();
        json!({"browser":true,"callback_uri":callback,"origin":origin})
    }
}
fn panel_environment(signals: PanelSignals) -> Value {
    let mut value = environment();
    let callback = (signals.proxy)();
    value["app_callback_uri"] = json!(callback);
    #[cfg(target_arch = "wasm32")]
    {
        if (signals.route)() {
            value["callback_uri"] = json!(callback);
        }
        value
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        value
    }
}
#[component]
pub(crate) fn ClientAuthorization(
    id: String,
    name: String,
    #[props(default = false)] server: bool,
    #[props(default)] on_server_saved: Callback<()>,
) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let sessions = use_context::<Signal<Sessions>>();
    let panel = use_signal(|| None::<ExtensionPanel>);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut drafts = use_signal(BTreeMap::<String, String>::new);
    let mut task = use_signal(|| None::<Task>);
    let mut restart = use_signal(|| 0u64);
    let proxy = use_memo(move || {
        let project = client.project.read();
        let address = if server {
            &project.callback_proxy_url
        } else {
            &project.client_callback_proxy_url
        };
        acheflow_media_api::workspace::callback_proxy_uri(address).unwrap_or_default()
    });
    #[cfg(target_arch = "wasm32")]
    let BrowserRoute(mut route) = use_context::<BrowserRoute>();
    use_drop(move || {
        if let Some(task) = task.peek().as_ref() {
            task.cancel();
        }
    });
    let identity = use_memo({
        let id = id.clone();
        move || {
            let p = client.project.read();
            (
                p.id.clone(),
                p.server_url.clone(),
                p.client_extensions
                    .get(&id)
                    .map(|s| s.config.clone())
                    .unwrap_or_default(),
            )
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    let native = use_signal(|| native::Mailbox::new(error));
    use_effect(move || {
        let _ = identity();
        let _ = proxy();
        #[cfg(target_arch = "wasm32")]
        let _ = route();
        if let Some(running) = task.take() {
            running.cancel();
        }
        drafts.write().clear();
    });
    let signals = PanelSignals {
        client,
        server,
        sessions,
        panel,
        error,
        busy,
        drafts,
        task,
        restart,
        identity,
        proxy,
        #[cfg(target_arch = "wasm32")]
        route,
        #[cfg(not(target_arch = "wasm32"))]
        native,
    };
    #[cfg(not(target_arch = "wasm32"))]
    native::register(id.clone(), signals);
    let installed = &catalog.installed[&id];
    let proxy_label = (signals.proxy)();
    #[cfg(target_arch = "wasm32")]
    let mut adapter = use_signal(|| None::<wasm_bindgen::JsValue>);
    #[cfg(target_arch = "wasm32")]
    let _prepare = use_resource({
        let source = installed.browser_auth.clone();
        move || {
            let source = source.clone();
            async move {
                if let Some(source) = source {
                    match browser::prepare(&source).await {
                        Ok(module) => adapter.set(Some(module)),
                        Err(_) => error.set(
                            "Platform sign-in could not load. Reopen this card or enter a token."
                                .into(),
                        ),
                    }
                }
            }
        }
    });
    use_initialization(id.clone(), installed, signals);
    let action = Callback::new({
        let id = id.clone();
        move |action_id: String| {
            dispatch(
                &id,
                action_id,
                signals,
                #[cfg(target_arch = "wasm32")]
                adapter.peek().clone(),
            )
        }
    });
    use_ticks(id.clone(), signals);
    let mut show_sign_in = use_signal(|| false);
    let authorized = server
        .then(|| {
            sessions
                .read()
                .get(&session_key(&identity(), &id))
                .and_then(|session| session.verified_server_account().map(str::to_owned))
        })
        .flatten();
    let sign_in = rsx! {
        {#[cfg(not(target_arch="wasm32"))] {
            if installed.manifest.authentication.as_ref().is_some_and(|auth|auth["native_callback"].is_string()) {
                rsx! {p{class:"form-help",role:"note",{trf("Callbacks return through {0}. That host’s page can read the response in the browser. Acheflow’s page does not save tokens; you trust the code served by that host. Change Callback proxy URL in Settings to use your own host.", &[&proxy_label])}}}
            } else {rsx!{}}
        } #[cfg(target_arch="wasm32")] {rsx!{}}}
        {#[cfg(target_arch="wasm32")] {
            // Provider modules own their sign-in transport and do not use redirects.
            if installed.browser_auth.is_none() {
                rsx! {div{class:"authorization-route",
                    p{class:"form-help",{tr("Sign-in return route")}}
                    div{class:"account-purpose",role:"group","aria-label":tr("Sign-in return route"),
                        for (hosted,label) in [(true,"Via callback proxy"),(false,"Direct to this studio")] {
                            button{r#type:"button",disabled:busy(),class:if route()==hosted{"selected"}else{""},"aria-pressed":(route()==hosted).to_string(),
                                onclick:move |_|{browser::save_route(hosted);route.set(hosted);},{tr(label)}
                            }
                        }
                    }
                    if route(){p{class:"form-help",role:"note",{trf("Authorization passes through {0}. The page receives your callback in the browser and returns it to this studio; Acheflow’s callback page does not save tokens. You trust the code served by that host. Continue only if you accept this route. Change Callback proxy URL in Settings to use your own host.", &[&proxy_label])}}}
                    else {p{class:"form-help",{tr("Register this studio’s exact HTTPS callback in your provider application. The studio’s existing server handles the return.")}}}
                }}
            } else {rsx!{}}
        } #[cfg(not(target_arch="wasm32"))] {rsx!{}}}
        if let Some(panel)=panel.read().as_ref(){
            h3{{tr_text(&panel.title)}}
            for widget in panel.widgets.clone(){{render_widget(widget,id.clone(),signals,action)}}
        }
    };
    rsx! {div{class:"client-authorization",
        if server {
            section {class:"server-setup-step server-setup-sign-in",
                h3 {{tr("1. Bot account")}}
                if let Some(account) = authorized.as_ref() {
                    p {class:"form-help", {trf("Signed in as {0}", &[account])}}
                    crate::server_settings::ActionButton {
                        class:"access-text-button", expanded:Some(show_sign_in()),
                        onclick:move |_|show_sign_in.toggle(),
                        if show_sign_in() {{tr("Hide sign-in settings")}} else {{tr("Show sign-in settings")}}
                    }
                } else {
                    p {class:"form-help", {tr("Sign in to the account the server will use to read chat.")}}
                }
                if authorized.is_none() || show_sign_in() {{sign_in}}
            }
        } else {{sign_in}}
        if server {
            server_account::ServerAccount {id:id.clone(),on_saved:{
                let id=id.clone();
                move |_|{
                    let mut sessions=sessions;
                    sessions.write().remove(&session_key(&identity(),&id));
                    on_server_saved.call(());
                }
            }}
        }
        if !server {p{class:"form-help extension-storage-note",if cfg!(target_arch="wasm32"){{tr("Your account stays in this browser session. Messages are sent directly from this device.")}}else{{tr("Your account is stored in this device’s workspace credential container. Messages are sent directly from this device.")}}}}

        if busy(){p{role:"status",{trf("Waiting for {0}…", &[&name])}}if task.read().is_some(){button{onclick:move|_|{if let Some(task)=task.take(){task.cancel();}busy.set(false);restart+=1;error.set("Operation cancelled.".into());},{tr("Cancel")}}}}
        if !error().is_empty(){p{class:"field-error",role:"alert",{tr_text(error())}}}
    }}
}

#[component]
pub(crate) fn AccountSummary(id: String) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    let sessions = use_context::<Signal<Sessions>>();
    let project = client.project.read();
    let key = (project.id.clone(), project.server_url.clone(), id);
    let account = sessions
        .read()
        .get(&key)
        .and_then(|session| session.credential_revision().map(|_| session.account_id()));
    rsx! {span{class:if account.is_some(){"badge account-connected"}else{"badge"},
        if let Some(ref account)=account {"{account}"}else{{tr("Account not connected")}}
    }}
}

type Owner = (String, String, BTreeMap<String, String>);
#[derive(Clone, Copy)]
struct PanelSignals {
    client: crate::control_client::ControlClient,
    server: bool,
    sessions: Signal<Sessions>,
    panel: Signal<Option<ExtensionPanel>>,
    error: Signal<String>,
    busy: Signal<bool>,
    drafts: Signal<BTreeMap<String, String>>,
    task: Signal<Option<Task>>,
    restart: Signal<u64>,
    identity: Memo<Owner>,
    proxy: Memo<String>,
    #[cfg(target_arch = "wasm32")]
    route: Signal<bool>,
    #[cfg(not(target_arch = "wasm32"))]
    native: Signal<native::Mailbox>,
}
fn use_initialization(
    id: String,
    installed: &acheflow_client::catalog::Installed,
    signals: PanelSignals,
) {
    let PanelSignals {
        mut sessions,
        mut panel,
        mut error,
        mut busy,
        restart,
        identity,
        ..
    } = signals;
    let _initialize = use_resource({
        let id = id.clone();
        let manifest = installed.manifest.clone();
        let module = installed.module.clone();
        move || {
            let _version = restart();
            let operation_environment = panel_environment(signals);
            let owner = identity();
            #[cfg(all(not(target_arch = "wasm32"), not(test)))]
            let storage_server = try_consume_context::<crate::server_access::AccessState>()
                .and_then(|state| state.session.read().as_ref().map(|s| s.server_id.clone()));
            let id = id.clone();
            let manifest = manifest.clone();
            let module = module.clone();
            let existing = sessions.write().remove(&session_key(&owner, &id));
            #[cfg(not(target_arch = "wasm32"))]
            signals.native.peek().begin_initialization();
            busy.set(true);
            async move {
                let result = async {
                    let mut session = existing.map(Ok).unwrap_or_else(|| {
                        if signals.server {
                            LocalSession::new_server_authorization(
                                manifest,
                                &module,
                                owner.2.clone(),
                            )
                        } else {
                            LocalSession::new(manifest, &module, owner.2.clone())
                        }
                    })?;
                    session.config = session.manifest.settings_config(&owner.2);
                    session.bind_workspace(&owner.0)?;
                    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
                    if !signals.server {
                        let server = storage_server
                            .ok_or("Connect to the server before opening device credentials.")?;
                        let workspace_name = signals.client.project.peek().name.clone();
                        let storage_owner = owner.clone();
                        session = crate::native_credentials::run(move || {
                            session.use_server_workspace_storage(
                                &server,
                                &storage_owner.1,
                                &storage_owner.0,
                                &workspace_name,
                            )?;
                            Ok(session)
                        })
                        .await?;
                    }
                    let effects = session.step(
                        json!({"type":"local_start"}),
                        &operation_environment,
                        now(),
                    )?;
                    drive(
                        session,
                        effects,
                        #[cfg(target_arch = "wasm32")]
                        None,
                        #[cfg(target_arch = "wasm32")]
                        operation_environment,
                        #[cfg(not(target_arch = "wasm32"))]
                        signals.native.peek().clone(),
                        #[cfg(not(target_arch = "wasm32"))]
                        native::Context::new(signals, owner.clone(), _version),
                    )
                    .await
                }
                .await;
                if identity() == owner && restart() == _version {
                    #[cfg(not(target_arch = "wasm32"))]
                    signals.native.peek().finish_initialization();
                    match result {
                        Ok((mut session, next)) => {
                            if let Err(reason) = session.flush_storage() {
                                error.set(reason);
                            } else {
                                error.set(String::new());
                            }
                            sessions.write().insert(session_key(&owner, &id), session);
                            panel.set(next);
                        }
                        Err(reason) => error.set(reason),
                    }
                    busy.set(false);
                }
            }
        }
    });
}
fn dispatch(
    id: &str,
    action_id: String,
    signals: PanelSignals,
    #[cfg(target_arch = "wasm32")] adapter: Option<wasm_bindgen::JsValue>,
) {
    let PanelSignals {
        mut sessions,
        mut panel,
        mut error,
        busy,
        mut drafts,
        identity,
        ..
    } = signals;
    let provider = id.to_owned();

    if busy() {
        return;
    }
    let owner = identity();
    let key = session_key(&owner, &provider);
    let Some(mut session) = sessions.write().remove(&key) else {
        return;
    };
    for (secret_id, value) in drafts.take() {
        // Empty replacement fields keep the saved credential. Disconnect clears it.
        if value.is_empty() {
            continue;
        }
        if let Err(reason) = session.set_secret(&secret_id, value) {
            error.set(reason);
            sessions.write().insert(key, session);
            return;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let callback = acheflow_client::browser::Callback::prepare().ok();
    let operation_environment = panel_environment(signals);
    #[cfg(not(target_arch = "wasm32"))]
    let operation_environment = {
        let mut environment = operation_environment;
        environment["callback_uri"] = json!(callback.as_ref().map(|c| c.uri()).unwrap_or_default());
        environment
    };
    let effects = match session.step(
        json!({"type":"local_action","action_id":action_id}),
        &operation_environment,
        now(),
    ) {
        Ok(effects) => effects,
        Err(reason) => {
            error.set(reason);
            return;
        }
    };
    if !effects.iter().any(|effect| {
        matches!(
            effect["type"].as_str(),
            Some("http" | "browser" | "browser_module")
        )
    }) {
        for effect in effects {
            if effect["type"] == "panel" {
                match serde_json::from_value(effect["panel"].clone()) {
                    Ok(next) => panel.set(Some(next)),
                    Err(_) => error.set("Invalid local panel.".into()),
                }
            }
        }
        if let Err(reason) = session.flush_storage() {
            error.set(reason);
        }
        sessions.write().insert(key, session);
        return;
    }
    #[cfg(target_arch = "wasm32")]
    let started = match browser::start_effect(&session, &effects, adapter, &operation_environment) {
        Ok(started) => started,
        Err(reason) => {
            error.set(reason);
            sessions.write().insert(key, session);
            return;
        }
    };
    start_operation(
        provider,
        session,
        effects,
        signals,
        #[cfg(not(target_arch = "wasm32"))]
        callback,
        #[cfg(target_arch = "wasm32")]
        started,
    );
}
fn start_operation(
    provider: String,
    session: LocalSession,
    effects: Vec<Value>,
    signals: PanelSignals,
    #[cfg(not(target_arch = "wasm32"))] callback: Option<acheflow_client::browser::Callback>,
    #[cfg(target_arch = "wasm32")] started: Option<browser::Login>,
) {
    let PanelSignals {
        client,
        mut sessions,
        mut panel,
        mut error,
        mut busy,
        mut task,
        identity,
        ..
    } = signals;
    let owner = identity();
    busy.set(true);
    error.set(String::new());
    let expected_proxy = signals.proxy.peek().clone();
    #[cfg(not(target_arch = "wasm32"))]
    let native_mailbox = signals.native.peek().clone();
    #[cfg(not(target_arch = "wasm32"))]
    let native_context =
        native::Context::new(signals, owner.clone(), (signals.restart)()).with_callback(callback);
    task.set(Some(spawn(async move {
        let result = drive(
            session,
            effects,
            #[cfg(target_arch = "wasm32")]
            started,
            #[cfg(target_arch = "wasm32")]
            panel_environment(signals),
            #[cfg(not(target_arch = "wasm32"))]
            native_mailbox,
            #[cfg(not(target_arch = "wasm32"))]
            native_context,
        )
        .await;
        if identity() == owner
            && *signals.proxy.peek() == expected_proxy
            && client
                .project
                .peek()
                .client_extensions
                .get(&provider)
                .is_some_and(|s| s.enabled)
        {
            match result {
                Ok((mut session, next)) => {
                    if let Err(reason) = session.flush_storage() {
                        error.set(reason);
                    }
                    sessions
                        .write()
                        .insert(session_key(&owner, &provider), session);
                    panel.set(next);
                }
                Err(reason) => error.set(reason),
            }
        }
        busy.set(false);
        task.set(None);
    })));
}
fn use_ticks(id: String, signals: PanelSignals) {
    let PanelSignals {
        mut sessions,
        mut panel,
        mut error,
        mut busy,
        identity,
        ..
    } = signals;
    let _ticks = use_resource({
        let id = id.clone();
        move || {
            let id = id.clone();
            async move {
                loop {
                    crate::scene_preview::pause(30_000).await;
                    if *busy.peek() {
                        continue;
                    }
                    let owner = identity.peek().clone();
                    let Some(mut session) = sessions.write().remove(&session_key(&owner, &id))
                    else {
                        continue;
                    };
                    let effects = match session.step(
                        json!({"type":"local_tick"}),
                        &panel_environment(signals),
                        now(),
                    ) {
                        Ok(effects) => effects,
                        Err(reason) => {
                            error.set(reason);
                            sessions.write().insert(session_key(&owner, &id), session);
                            continue;
                        }
                    };
                    busy.set(true);
                    let result = drive(
                        session,
                        effects,
                        #[cfg(target_arch = "wasm32")]
                        None,
                        #[cfg(target_arch = "wasm32")]
                        panel_environment(signals),
                        #[cfg(not(target_arch = "wasm32"))]
                        signals.native.peek().clone(),
                        #[cfg(not(target_arch = "wasm32"))]
                        native::Context::new(signals, owner.clone(), (signals.restart)()),
                    )
                    .await;
                    if identity.peek().clone() == owner {
                        match result {
                            Ok((mut session, next)) => {
                                if let Err(reason) = session.flush_storage() {
                                    error.set(reason);
                                }
                                sessions.write().insert(session_key(&owner, &id), session);
                                if panel.peek().as_ref() != next.as_ref() {
                                    panel.set(next);
                                }
                            }
                            Err(reason) => error.set(reason),
                        }
                    }
                    busy.set(false);
                }
            }
        }
    });
}
#[component]
fn LocalSetting(extension: String, id: String) -> Element {
    let catalog = use_context::<Rc<ClientCatalog>>();
    let setting = catalog
        .installed
        .get(&extension)
        .and_then(|installed| {
            installed
                .manifest
                .settings
                .iter()
                .find(|s| s.id == id && !s.secret && !s.toggle)
        })
        .cloned();
    match setting {
        Some(setting) => rsx! {crate::interaction::ExtensionSetting{extension,setting,local:true}},
        None => {
            rsx! {p{class:"field-error",role:"alert",{tr("Unknown public extension setting.")}}}
        }
    }
}

fn render_widget(
    widget: PanelWidget,
    extension: String,
    signals: PanelSignals,
    action: Callback<String>,
) -> Element {
    let PanelSignals {
        busy, mut drafts, ..
    } = signals;
    match widget {
        PanelWidget::Label { text } => {
            let label = if let Some(scopes) = text.strip_prefix("Requested permissions: ")
                && scopes != "no privileged scopes."
            {
                trf("Requested permissions: {0}", &[&scopes])
            } else if let Some(account) = text.strip_prefix("Authorized locally as ") {
                trf("Authorized locally as {0}", &[&account])
            } else {
                tr_text(&text)
            };
            rsx! {p{class:"form-help","{label}"}}
        }
        PanelWidget::Button {
            id,
            label,
            primary,
            requires,
        } => {
            let key_id = id.clone();
            let disabled = busy() || !required_inputs_ready(&requires, &extension, signals);
            rsx! {button{class:if primary{"local-extension-action primary"}else{"local-extension-action"},disabled,onclick:move|_|{if !disabled {action.call(id.clone());}},onkeydown:move|event|{if !disabled && (event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into())){event.prevent_default();action.call(key_id.clone());}},{tr_text(&label)}}}
        }
        PanelWidget::Row { widgets } => {
            rsx! {div{class:"extension-action-row",for widget in widgets{{render_widget(widget,extension.clone(),signals,action)}}}}
        }
        PanelWidget::Disclosure { label, widgets } => {
            rsx! {crate::extension_panel::PanelDisclosure{label:tr_text(label),widgets,render:Callback::new(move|widget|render_widget(widget,extension.clone(),signals,action))}}
        }
        PanelWidget::SecretInput { id, label } => {
            let saved = signals
                .sessions
                .read()
                .get(&session_key(&signals.identity.peek(), &extension))
                .is_some_and(|s| s.has_secret(&id));
            rsx! {label{class:"field",span{{tr_text(&label)}}input{r#type:"password",autocomplete:"off",placeholder:if saved{"********"}else{""},disabled:busy(),maxlength:8192,value:drafts.read().get(&id).cloned().unwrap_or_default(),oninput:move|event|{drafts.write().insert(id.clone(),event.value());}}
                if saved {span{class:"form-help local-secret-saved",{tr("Saved locally. Leave blank to keep it, or enter a new value to replace it.")}}}
            }}
        }
        PanelWidget::Link { label, url } => {
            rsx! {a{href:url,target:"_blank",rel:"noopener noreferrer",{tr_text(&label)}}}
        }
        PanelWidget::SettingInput { id } => rsx! {LocalSetting{extension,id}},
        PanelWidget::Metric { label, value } => rsx! {p{{tr_text(&label)}": {value}"}},
        PanelWidget::CopyText { label, value } => {
            rsx! {crate::extension_panel::CopyText{label:tr_text(label),value}}
        }
        _ => rsx! {p{class:"field-error",{tr("Unsupported local panel widget.")}}},
    }
}

fn required_inputs_ready(requires: &[String], extension: &str, signals: PanelSignals) -> bool {
    let owner = (signals.identity)();
    let sessions = signals.sessions.read();
    let session = sessions.get(&session_key(&owner, extension));
    let drafts = signals.drafts.read();
    requires.iter().all(|id| {
        let Some(session) = session else { return false };
        if let Some(setting) = session
            .manifest
            .settings
            .iter()
            .find(|s| &s.id == id && !s.secret && !s.toggle)
        {
            return owner
                .2
                .get(id)
                .is_some_and(|v| valid_required_input(v, setting.max_length));
        }
        session.manifest.secret_fields.contains_key(id)
            && drafts
                .get(id)
                .filter(|value| !value.is_empty())
                .map_or_else(|| session.has_secret(id), |v| valid_required_input(v, 8192))
    })
}

fn valid_required_input(value: &str, max_length: usize) -> bool {
    !value.is_empty() && value.len() <= max_length && !value.chars().any(char::is_whitespace)
}
#[cfg(target_arch = "wasm32")]
async fn drive(
    mut session: LocalSession,
    effects: Vec<Value>,
    #[cfg(target_arch = "wasm32")] mut started: Option<browser::Login>,
    operation_environment: Value,
) -> Result<(LocalSession, Option<ExtensionPanel>), String> {
    let mut pending = VecDeque::from(effects);
    let mut panel = None;
    for _ in 0..128 {
        let Some(effect) = pending.pop_front() else {
            return Ok((session, panel));
        };
        let input = match effect["type"].as_str() {
            Some("panel") => {
                panel = Some(
                    serde_json::from_value(effect["panel"].clone())
                        .map_err(|_| "Invalid local panel.")?,
                );
                continue;
            }
            Some("http") => session.http(&effect).await,
            Some("browser" | "browser_module") => {
                #[cfg(not(target_arch = "wasm32"))]
                let response = async {
                    let url = acheflow_client::transport::allowed_url(
                        effect["url"].as_str().ok_or("Missing browser URL.")?,
                        &session.manifest,
                        false,
                    )?;
                    let callback = acheflow_client::browser::Callback::bind().await?;
                    callback.open(url.as_str())?;
                    callback.receive().await
                }
                .await;
                #[cfg(target_arch = "wasm32")]
                let response = match started.take() {
                    Some(login) => login.finish().await,
                    None => Err("Start account connection with its button.".into()),
                };
                match response {
                    Ok(mut payload) => {
                        session.capture(&mut payload, &effect["capture"])?;
                        json!({"type":"local_browser","payload":payload})
                    }
                    Err(_) => {
                        json!({"type":"local_browser","payload":null,"error":"Browser authorization interrupted."})
                    }
                }
            }
            Some("status" | "failure") => continue,
            _ => return Err("Unsupported local effect.".into()),
        };
        pending.extend(session.step(input, &operation_environment, now())?);
    }
    Err("Local panel event queue exceeded.".into())
}
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
use native::drive;

// A test driver for callback/lease protocol fixtures. Production clients do not
// mount a reader/reactor; shared chat is delivered by the server.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod execution;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod device;
