//! Shared connection settings and native-only process controls.
mod callback_proxy;
mod services;
use crate::localization::{tr, tr_text, trf};
use crate::project::Workspace;
use acheflow_media_api::server::*;
use dioxus_native::prelude::*;
use serde::{Deserialize, Serialize};
use services::*;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod native;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ServerPreferences {
    #[serde(alias = "client_modes", deserialize_with = "read_services")]
    pub services: Services,
    pub start_with_client: bool,
    pub keep_running_on_exit: bool,
    pub allow_network: bool,
    pub http_port: u16,
    pub rtmp_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffmpeg_path: Option<String>,
}
impl Default for ServerPreferences {
    fn default() -> Self {
        Self {
            services: preset("Full Studio"),
            start_with_client: false,
            keep_running_on_exit: false,
            allow_network: false,
            http_port: 21295,
            rtmp_port: 1935,
            ffmpeg_path: None,
        }
    }
}
impl ServerPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if [self.http_port, self.rtmp_port].contains(&0) || self.http_port == self.rtmp_port {
            return Err("Enter two different ports from 1 to 65535".into());
        }
        Ok(())
    }
}

/// Blitz does not synthesize button/checkbox activation for Space and Enter.
/// Prevent the default so the same handler also fires once in browsers.
#[component]
pub(crate) fn ActionButton(
    #[props(default)] class: String,
    #[props(default)] id: String,
    #[props(default)] aria_label: Option<String>,
    controls: Option<String>,
    #[props(default)] disabled: bool,
    expanded: Option<bool>,
    pressed: Option<bool>,
    onclick: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {button {id,class,disabled,"aria-label":aria_label,"aria-controls":controls,"aria-expanded":expanded.map(|v|v.to_string()),"aria-pressed":pressed.map(|v|v.to_string()),
        onclick:move |_|{if !disabled {onclick.call(());}},
        onkeydown:move |event|{
            if !disabled && !event.is_auto_repeating() && (event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into())) {
                event.prevent_default();onclick.call(());
            }
        },
        {children}
    }}
}
#[derive(Clone, Copy, PartialEq)]
struct ServerState {
    available: Signal<Option<bool>>,
    info: Signal<Option<ServerInfo>>,
    error: Signal<String>,
    #[cfg(not(target_arch = "wasm32"))]
    busy: Signal<bool>,
    #[cfg(not(target_arch = "wasm32"))]
    operation: Signal<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    process: Signal<acheflow_client::server::Status>,
    #[cfg(not(target_arch = "wasm32"))]
    external: Signal<Option<ServerInfo>>,
    #[cfg(not(target_arch = "wasm32"))]
    logs: Signal<Vec<String>>,
}
pub(crate) fn provide(project: Signal<Workspace>, catalog: Signal<crate::workspaces::Catalog>) {
    let mut state = ServerState {
        available: use_signal(|| None),
        info: use_signal(|| None),
        error: use_signal(String::new),
        #[cfg(not(target_arch = "wasm32"))]
        busy: use_signal(|| false),
        #[cfg(not(target_arch = "wasm32"))]
        operation: use_signal(|| 0),
        #[cfg(not(target_arch = "wasm32"))]
        process: use_signal(Default::default),
        #[cfg(not(target_arch = "wasm32"))]
        external: use_signal(|| None),
        #[cfg(not(target_arch = "wasm32"))]
        logs: use_signal(Vec::new),
    };
    use_context_provider(|| state);
    let target = use_memo(move || crate::media::server_url(&project.read(), "/api/server/info"));
    use_resource(move || {
        let target = target();
        state.available.set(None);
        state.info.set(None);
        async move {
            loop {
                let result = match &target {
                    Ok(url) => fetch_info(url).await,
                    Err(_) => None,
                };
                state.available.set(Some(result.is_some()));
                if *state.info.peek() != result {
                    state.info.set(result);
                }
                pause().await;
            }
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    native::provide(state, project, catalog);
    #[cfg(target_arch = "wasm32")]
    let _ = catalog;
}
pub(crate) fn selected_server_process() -> Option<u32> {
    try_consume_context::<ServerState>()
        .and_then(|state| state.info.read().as_ref().map(|info| info.process_id))
}

async fn fetch_info(url: &str) -> Option<ServerInfo> {
    reqwest::Client::new()
        .get(url)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()
}
async fn pause() {
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(2000).await;
}
#[cfg(not(target_arch = "wasm32"))]
fn local_target(workspace: &Workspace, port: u16) -> bool {
    let Ok(url) = crate::media::server_url(workspace, "")
        .and_then(|url| url::Url::parse(&url).map_err(|e| e.to_string()))
    else {
        return false;
    };
    let local = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    };
    local
        && url.scheme() == "http"
        && (workspace.server_url.is_empty() || url.port_or_known_default() == Some(port))
        && url.path() == "/"
}

#[cfg(not(target_arch = "wasm32"))]
fn local_endpoint_if_current(
    workspace: &Workspace,
    identity: &(String, String),
    port: u16,
) -> Option<String> {
    (identity.0 == workspace.id
        && identity.1 == workspace.server_url
        && local_target(workspace, port))
    .then(|| format!("http://127.0.0.1:{port}"))
}

pub(crate) fn service_allowed(
    service: &str,
    permission: acheflow_media_api::access::Permission,
) -> bool {
    let access = try_consume_context::<crate::server_access::AccessState>();
    let connected = access.is_some_and(|a| a.session.read().is_some());
    let Some(state) = try_consume_context::<ServerState>() else {
        return !connected || crate::server_access::allows(permission);
    };
    let info = state.info.read();
    match info.as_ref() {
        Some(info) => match &info.services {
            Some(modes) => {
                modes.iter().any(|s| s.id == service && s.ready())
                    && (!connected || crate::server_access::allows(permission))
            }
            None => true, // Older servers only understand functional permissions.
        },
        None => !connected,
    }
}

pub(crate) fn availability() -> &'static str {
    let state = use_context::<ServerState>();
    match (state.available)() {
        None => "Checking API…",
        Some(true) => "API available",
        Some(false) => "API unavailable",
    }
}
#[component]
pub(crate) fn ServerSettings(
    project: Signal<Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    storage_status: Signal<crate::workspaces::StorageStatus>,
) -> Element {
    let state = use_context::<ServerState>();
    let mut address_error = use_signal(String::new);
    let mut address = use_signal(|| project.peek().server_url.clone());
    let target =
        use_memo(move || crate::media::server_url(&project.read(), "").unwrap_or_default());
    use_effect(move || address.set(target()));
    let availability = availability();
    rsx! {
        section {class:"panel server-settings",
            div {class:"panel-heading",div {h2 {{tr("Server")}}p {{tr("Choose the server for this workspace.")}}}span {class:"badge",role:"status",{tr(availability)}}}
            div {class:"padded",
                div {class:"server-connection",
                    label {class:"field",span {{tr("Workspace server address")}}
                        input {r#type:"text","aria-label":tr("Workspace server address"),value:address(),disabled:!crate::media::can_choose_server(),oninput:move|e|address.set(e.value())}
                    }
                    if crate::media::can_choose_server() {ActionButton {onclick:move |_|{
                        match acheflow_media_api::workspace::normalize_server_url(&address.peek()) {
                            Ok(url)=>{let mut project=project;project.write().server_url=url;address_error.set(String::new());},
                            Err(error)=>address_error.set(error),
                        }
                    },{tr("Connect")}}}
                }
                if let Some(info)=(state.info)() {p {class:"form-help",{trf("Server v{0}", &[&info.version])}}}
                if !crate::media::can_choose_server() {p {class:"form-help",{tr("This browser client is connected to the server hosting it.")}}}
                {local_server_choice(project, catalog, state)}
                if !address_error().is_empty() {p {class:"error",role:"alert",{tr_text(address_error())}}}
                p {class:"form-help",role:"status",{storage_status.read().label()}}
            }
            if let Some(rows)=(state.info)().and_then(|i|i.services) {
                if let Ok(endpoint)=crate::media::server_url(&project.read(),"/api/server/settings/services") {
                    RemoteServices {key:"{endpoint}",endpoint,rows}
                }
            }
            crate::egress::Settings {project}
            if crate::media::encoders_visible() {ServerEncoderInventory {project}}
        }
        callback_proxy::CallbackProxySettings{project}
    }
}

#[component]
fn ServerEncoderInventory(project: Signal<Workspace>) -> Element {
    let (capabilities, refresh) = crate::media::use_capabilities(project);
    rsx! {crate::media::FfmpegStatus {capabilities,refresh}}
}
fn local_server_choice(
    mut project: Signal<Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    state: ServerState,
) -> Element {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let process = (state.process)();
        let ready = process.phase == acheflow_client::server::Phase::Ready
            || (state.external)().is_some_and(|info| Some(info.process_id) != process.pid);
        let port = catalog.read().server_preferences().http_port;
        rsx! {
            ActionButton {id:"use-local-server",disabled:(state.busy)() || !ready,
                onclick:move |_|project.write().server_url=format!("http://127.0.0.1:{port}"),
                {tr("Use local server")}
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (&mut project, catalog, state);
        VNode::empty()
    }
}

#[component]
pub(crate) fn LocalSettings(
    project: Signal<Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
) -> Element {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let state = use_context::<ServerState>();
        rsx! {
            section {class:"panel local-server",
                div {class:"padded",
                    LocalControls {project,catalog,state}
                    if !(state.error)().is_empty() {p {class:"error",role:"alert",{tr_text((state.error)())}}}
                    StartupLogs {}
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (project, catalog);
        VNode::empty()
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[component]
fn LocalControls(
    project: Signal<Workspace>,
    mut catalog: Signal<crate::workspaces::Catalog>,
    state: ServerState,
) -> Element {
    use acheflow_client::server::{LocalServer, Phase};
    use std::sync::Arc;
    let manager = use_context::<Option<Arc<LocalServer>>>();
    let preferences = catalog.read().server_preferences();
    let process = (state.process)();
    let owned = process.pid.is_some();
    let external = (state.external)().filter(|info| Some(info.process_id) != process.pid);
    let busy = (state.busy)();
    let mut http = use_signal(|| preferences.http_port.to_string());
    let mut rtmp = use_signal(|| preferences.rtmp_port.to_string());
    let mut ports_error = use_signal(String::new);
    let label = if external.is_some() && !owned {
        "Running externally"
    } else {
        match process.phase {
            Phase::Stopped => "Stopped",
            Phase::Starting => "Starting…",
            Phase::Ready => "Ready",
            Phase::Unavailable => "Process running · API unavailable",
            Phase::Stopping => "Stopping…",
            Phase::Exited => "Exited",
            Phase::Failed => "Failed",
            Phase::Detached => "Running externally",
        }
    };
    let keyboard_manager = manager.clone();
    let start_manager = manager.clone();
    let stop_manager = manager.clone();
    let restart_manager = manager.clone();
    let preferences_start = preferences.clone();
    let preferences_stop = preferences.clone();
    let preferences_restart = preferences.clone();
    let version = process
        .info
        .as_ref()
        .or(external.as_ref())
        .map(|info| info.version.clone())
        .unwrap_or_else(|| "—".into());
    rsx! {
        div {
            div {class:"server-section-heading",h3 {{tr("Local server")}}span {class:"badge",role:"status",{tr(label)}}}
            div {class:"server-actions",
                ActionButton {id:"local-server-start",disabled:busy||owned||external.is_some()||manager.is_none(),onclick:move|_|native::action(state,project,preferences_start.clone(),"start",start_manager.clone()),{tr("Start server")}}
                ActionButton {id:"local-server-stop",disabled:!owned||process.phase==Phase::Stopping,onclick:move|_|native::action(state,project,preferences_stop.clone(),"stop",stop_manager.clone()),{tr("Stop server")}}
                ActionButton {id:"local-server-restart",disabled:busy||!owned,onclick:move|_|native::action(state,project,preferences_restart.clone(),"restart",restart_manager.clone()),{tr("Restart server")}}
            }
            if external.is_some()&&!owned {p {class:"form-help",{tr("This server was started outside this client. It can be used here; stop it from its owner.")}}}
            if owned {p {class:"form-help",{trf("Owned process: {0}", &[&process.pid.unwrap_or_default()])}}}
            p {class:"form-help",{trf("Endpoint: http://127.0.0.1:{0} · Version: {1}", &[&preferences.http_port, &version])}}
            div {class:"server-ports",
                label {class:"field",span {{tr("HTTP port")}}input {r#type:"text",inputmode:"numeric",pattern:"[0-9]*","aria-label":tr("Local HTTP port"),value:http(),disabled:owned||busy,oninput:move|e|http.set(e.value())}}
                label {class:"field",span {{tr("RTMP port")}}input {r#type:"text",inputmode:"numeric",pattern:"[0-9]*","aria-label":tr("Local RTMP port"),value:rtmp(),disabled:owned||busy,oninput:move|e|rtmp.set(e.value())}}
                ActionButton {disabled:owned||busy,onclick:move|_|{
                    let mut prefs=catalog.peek().server_preferences();
                    let parsed=http.peek().parse::<u16>().ok().zip(rtmp.peek().parse::<u16>().ok());
                    if let Some((h,r))=parsed {prefs.http_port=h;prefs.rtmp_port=r;}
                    match parsed.ok_or_else(||"Enter two different ports from 1 to 65535".to_string()).and_then(|_|prefs.validate()) {
                        Ok(())=>{catalog.write().set_server_preferences(prefs);ports_error.set(String::new());},
                        Err(error)=>ports_error.set(error),
                    }
                },{tr("Save ports")}}
            }
            if !ports_error().is_empty() {p {class:"error",role:"alert",{tr_text(ports_error())}}}
            FfmpegPathSetting {catalog,busy}
            ServiceChoices {selected:preferences.services.clone(),definitions:builtins(),busy, prefix:"local",
                onchange:move |services|{
                    let mut prefs=catalog.peek().server_preferences();
                    prefs.services=services;
                    catalog.write().set_server_preferences(prefs);
                }
            }
            p {class:"form-help",{tr("Local startup settings apply on restart.")}}
            div {class:"server-preferences",
                label {input {r#type:"checkbox",id:"server-allow-network",checked:preferences.allow_network,disabled:busy,
                    onkeydown:move|e|{if !busy && !e.is_auto_repeating() && (e.key()==Key::Character(" ".into())||e.key()==Key::Named(NamedKey::Enter)) {e.prevent_default();let mut prefs=catalog.peek().server_preferences();prefs.allow_network= !prefs.allow_network;catalog.write().set_server_preferences(prefs);}},
                    oninput:move|e|{if !busy {let mut prefs=catalog.peek().server_preferences();prefs.allow_network=e.checked();catalog.write().set_server_preferences(prefs);}}
                }
                    span {class:"server-check","aria-hidden":"true","data-checked":preferences.allow_network.to_string(),
                        if preferences.allow_network {"✓"}
                    }
                    span {{tr("Allow connections from other devices")}}}
            }
            p {class:"form-help",{tr("Keep off for localhost only. Enable for network access; start or restart the server to apply.")}}
            if preferences.allow_network {p {class:"form-help",{trf("On another device, use this computer’s network IP and HTTP port {0}.", &[&preferences.http_port])}}}
            div {class:"server-preferences",
                label {input {r#type:"checkbox",id:"server-auto-start",checked:preferences.start_with_client,onkeydown:move|e|{if !e.is_auto_repeating() && (e.key()==Key::Character(" ".into())||e.key()==Key::Named(NamedKey::Enter)) {e.prevent_default();let mut prefs=catalog.peek().server_preferences();prefs.start_with_client= !prefs.start_with_client;catalog.write().set_server_preferences(prefs);}},oninput:move|e|{let mut prefs=catalog.peek().server_preferences();prefs.start_with_client=e.checked();catalog.write().set_server_preferences(prefs);}}
                    span {class:"server-check","aria-hidden":"true","data-checked":preferences.start_with_client.to_string(),
                        if preferences.start_with_client {"✓"}
                    }
                    span {{tr("Start local server with the desktop app")}}}
                label {input {r#type:"checkbox",id:"server-keep-running",checked:preferences.keep_running_on_exit,onkeydown:move|e|{if !e.is_auto_repeating() && (e.key()==Key::Character(" ".into())||e.key()==Key::Named(NamedKey::Enter)) {e.prevent_default();let mut prefs=catalog.peek().server_preferences();prefs.keep_running_on_exit= !prefs.keep_running_on_exit;if let Some(manager)=&keyboard_manager {manager.set_keep_running_on_exit(prefs.keep_running_on_exit);}catalog.write().set_server_preferences(prefs);}},oninput:move|e|{let mut prefs=catalog.peek().server_preferences();prefs.keep_running_on_exit=e.checked();if let Some(manager)=&manager {manager.set_keep_running_on_exit(prefs.keep_running_on_exit);}catalog.write().set_server_preferences(prefs);}}
                    span {class:"server-check","aria-hidden":"true","data-checked":preferences.keep_running_on_exit.to_string(),
                        if preferences.keep_running_on_exit {"✓"}
                    }
                    span {{tr("Keep local server running when the app closes")}}}
            }
            if let Some(error)=process.error && (state.error)().is_empty() {p {class:"error",role:"alert",{tr_text(error.to_string())}}}
            if process.forced_stop {p {class:"form-help",{tr("The last process needed forced termination.")}}}
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[component]
fn FfmpegPathSetting(mut catalog: Signal<crate::workspaces::Catalog>, busy: bool) -> Element {
    let saved = catalog
        .read()
        .server_preferences()
        .ffmpeg_path
        .unwrap_or_default();
    let mut draft = use_signal(|| saved.clone());
    let mut error = use_signal(String::new);
    rsx! {
        div {class:"server-actions",
            label {class:"field",span {{tr("FFmpeg executable")}}
                input {id:"local-ffmpeg-path",r#type:"text",value:draft(),placeholder:tr("Automatic discovery"),disabled:busy,
                    oninput:move |event| {draft.set(event.value());error.set(String::new());}}
            }
            ActionButton {id:"save-local-ffmpeg-path",disabled:busy||draft().trim()==saved,onclick:move |_| {
                let value=draft.peek().trim().to_owned();
                match native::ffmpeg_path(&value) {
                    Ok(path)=>{
                        let mut preferences=catalog.peek().server_preferences();
                        preferences.ffmpeg_path=path;
                        catalog.write().set_server_preferences(preferences);
                        draft.set(value);
                        error.set(String::new());
                    }
                    Err(message)=>error.set(message),
                }
            },{tr("Save FFmpeg path")}}
        }
        p {class:"form-help",{tr("Enter an absolute path if automatic discovery misses FFmpeg. Restart the local server to apply.")}}
        if !error().is_empty() {p {class:"error",role:"alert",{tr_text(error())}}}
    }
}

#[component]
fn StartupLogs() -> Element {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let state = use_context::<ServerState>();
        rsx! {details {class:"startup-logs",summary {{tr("Local process output")}}
            p {class:"form-help",{tr("Output captured from the local server started by this client. It may differ from the selected server.")}}
            pre {class:"server-logs",tabindex:"0","aria-label":tr("Recent local server logs"),if (state.logs)().is_empty(){{tr("No output from this client’s server yet.")}}else{"{(state.logs)().join(\"\")}"}}
        }}
    }
    #[cfg(target_arch = "wasm32")]
    {
        VNode::empty()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

// Convert the old catalog selection once without broadening it.
fn read_services<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Services, D::Error> {
    let mut ids = Services::deserialize(d)?;
    for (old, id) in [("live", LIVE), ("relay", RELAY), ("moderation", MODERATION)] {
        if ids.remove(old) {
            ids.insert(id.into());
            if id != MODERATION {
                ids.insert(MEDIA.into());
            }
        }
    }
    Ok(ids)
}

pub(crate) fn ready_services() -> Services {
    let Some(state) = try_consume_context::<ServerState>() else {
        return Services::new();
    };
    state
        .info
        .read()
        .as_ref()
        .and_then(|i| i.services.as_ref())
        .into_iter()
        .flatten()
        .filter(|s| s.ready())
        .map(|s| s.id.clone())
        .collect()
}
