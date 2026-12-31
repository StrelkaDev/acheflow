//! A separate, ephemeral authorizer for the server part. No device vault access.
use super::*;
use crate::localization::{tr, tr_text, trf};
use crate::{control_client::ControlClient, server_access, server_settings::ActionButton};
use acheflow_extension_api::{integration::GuestManifest, parts::ExecutionHost};
use acheflow_media_api::access::Permission as P;

pub(super) fn provider_state(client: ControlClient, id: &str) -> Option<String> {
    let workspace = client.project.read();
    client
        .state
        .read()
        .as_ref()
        .filter(|status| status.workspace_id.as_deref() == Some(workspace.id.as_str()))
        .and_then(|status| {
            status
                .server_providers
                .iter()
                .find(|provider| provider.provider == id)
        })
        .map(|provider| provider.state.clone())
}

#[component]
pub(crate) fn ServerSettings() -> Element {
    let client = use_context::<ControlClient>();
    let identity = use_memo(move || {
        (
            client.project.read().id.clone(),
            client.project.read().server_url.clone(),
            server_access::identity(),
            server_access::allows(P::ExtensionsConfigure),
        )
    });
    let catalog = use_resource(move || {
        let owner = identity();
        async move {
            if !owner.3 {
                return Ok(Vec::new());
            }
            let url = crate::media::server_url(
                &client.project.peek(),
                "/api/extensions/server-providers",
            )?;
            let result = server_access::get::<Vec<GuestManifest>>(&url).await?;
            if identity() != owner {
                return Err("Server access changed.".to_owned());
            }
            result
                .into_iter()
                .map(|m| {
                    serde_json::to_string(&m).map_err(|_| "Invalid server manifest.".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()
        }
    });
    if !server_access::allows(P::ExtensionsConfigure) {
        return rsx! {p{class:"form-help",{tr("Your role can view shared chat. Server integration settings require extension configuration permission.")}}};
    }
    match &*catalog.read_unchecked() {
        Some(Ok(manifests)) => {
            rsx! {for source in manifests {ServerCard{key:"{identity():?}:{source}",source:source.clone()}}}
        }
        Some(Err(error)) => rsx! {p{class:"field-error",{tr_text(error)}}},
        None => rsx! {p{class:"form-help",{tr("Loading server integrations…")}}},
    }
}
#[component]
fn ServerCard(source: String) -> Element {
    let manifest: GuestManifest = match serde_json::from_str(&source) {
        Ok(m) => m,
        Err(_) => return rsx! {},
    };
    let mut expanded = use_signal(|| false);
    let client = use_context::<ControlClient>();
    let current = client
        .project
        .read()
        .server_integrations
        .get(&manifest.id)
        .cloned();
    let state = provider_state(client, &manifest.id).unwrap_or_default();
    let label = match state.as_str() {
        "running" => "Connected",
        "waiting_for_assignment" => "Waiting for channel assignment",
        "needs_authorization" => "Sign-in required",
        "storage_unavailable" => "Credential storage unavailable",
        "not_authorized" => "Channel permission required",
        "channel_mismatch" => "Reconnect to select the account channel",
        "reconnecting" => "Reconnecting",
        "failed" => "Unavailable",
        "stopped" if current.is_some() => "Stopped",
        "starting" | "connecting" => "Connecting",
        _ => "Not configured",
    };
    rsx! {section{class:"panel extension-card server-integration",
        div{class:"panel-heading",
            div{class:"extension-card-heading",
                div{class:"extension-identity",h2{"{manifest.name} · "{manifest.version.as_deref().unwrap_or_else(|| tr("Unversioned"))}}span{class:if state=="running"{"badge account-connected"}else{"badge"},{tr(label)}}}
                if let Some(binding)=current {p{class:"form-help",{trf("{0} · Channel {1}", &[&binding.account_id, &binding.channel_id])}}}
                else{p{class:"form-help",{tr("Connect the server account to collect shared chat.")}}}
            }
            ActionButton{expanded:Some(expanded()),onclick:move|_|expanded.set(!expanded()),if expanded(){{tr("Close settings")}}else{{tr("Account & settings")}}}
        }
        if state=="storage_unavailable" {p{class:"padded form-help",role:"alert",{tr("The server could not open the saved account. Check the server credential store, then choose Retry saved account in Account & settings.")}}}
        if expanded(){div{class:"padded extension-settings",ServerLoad{source}}}
    }}
}
#[component]
fn ServerLoad(source: String) -> Element {
    let client = use_context::<ControlClient>();
    let installed = use_context::<Rc<ClientCatalog>>();
    let source_for_load = source.clone();
    let module = use_resource(move || {
        let source = source_for_load.clone();
        let can_run = server_access::allows(P::ExtensionsRun);
        async move {
            let manifest: GuestManifest =
                serde_json::from_str(&source).map_err(|_| "Invalid server manifest.")?;
            let settings_url = crate::media::server_url(
                &client.project.peek(),
                &format!("/api/access/server-accounts/{}", manifest.id),
            )?;
            let settings = server_access::get::<
                acheflow_media_api::server_provider::ServerIntegrationSettings,
            >(&settings_url)
            .await?;
            if settings.workspace_id.as_deref() != Some(client.project.peek().id.as_str()) {
                return Err("Open the shared server workspace first.".to_owned());
            }
            let settings =
                serde_json::to_string(&settings).map_err(|_| "Invalid server settings.")?;
            if !can_run {
                return Ok((Vec::new(), settings));
            }
            let url = crate::media::server_url(
                &client.project.peek(),
                &format!("/api/extensions/server-providers/{}/module", manifest.id),
            )?;
            server_account::require_secure(&url)?;
            let response = server_access::request(reqwest::Method::GET, &url)?
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
                .map_err(|_| "Cannot load server authorization.")?;
            if !response.status().is_success() {
                return Err("Authorization code is unavailable. Check execution permission and package approval.".to_owned());
            }
            if response
                .content_length()
                .is_some_and(|n| n > 4 * 1024 * 1024)
            {
                return Err("Server module exceeds limit.".into());
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|_| "Cannot read server authorization.")?;
            if bytes.len() > 4 * 1024 * 1024 {
                return Err("Server module exceeds limit.".into());
            }
            Ok((bytes.to_vec(), settings))
        }
    });
    let adapter = serde_json::from_str::<GuestManifest>(&source)
        .ok()
        .and_then(|m| installed.installed.get(&m.id))
        .and_then(|i| i.browser_auth.clone());
    match &*module.read_unchecked() {
        Some(Ok((module, settings))) => {
            rsx! {ServerAuthorization{source,module:module.clone(),adapter,settings_source:settings.clone()}}
        }
        Some(Err(error)) => rsx! {p{class:"field-error",{tr_text(error)}}},
        None => rsx! {p{class:"form-help",{tr("Loading authorization…")}}},
    }
}
#[component]
fn ServerAuthorization(
    source: String,
    module: Vec<u8>,
    adapter: Option<String>,
    settings_source: String,
) -> Element {
    let original = use_context::<ControlClient>();
    let mut manifest: GuestManifest = serde_json::from_str(&source).unwrap();
    manifest = match manifest.select_part(ExecutionHost::Server) {
        Ok(Some(m)) => m,
        _ => return rsx! {p{class:"field-error",{tr("Invalid server extension part.")}}},
    };
    let id = manifest.id.clone();
    let name = manifest.name.clone();
    let mut project = use_signal(|| original.project.peek().clone());
    let callback_proxy = use_memo(move || original.project.read().callback_proxy_url.clone());
    use_effect(move || project.write().callback_proxy_url = callback_proxy());
    let sessions = use_signal(Sessions::new);
    use_context_provider(|| sessions);
    let saved = try_consume_context::<ServerDrafts>();
    let draft_key = (
        original.project.peek().id.clone(),
        original.project.peek().server_url.clone(),
        id.clone(),
    );
    let read_key = draft_key.clone();
    let save_id = id.clone();
    use_drop(move || {
        if let Some(saved) = saved {
            let mut drafts = saved.0;
            let config = project
                .peek()
                .client_extensions
                .get(&save_id)
                .map(|s| s.config.clone());
            if let Some(config) = config {
                drafts.write().insert(draft_key, config);
            }
        }
    });
    use_hook(|| {
        let settings: acheflow_media_api::server_provider::ServerIntegrationSettings =
            serde_json::from_str(&settings_source).unwrap();
        let binding = settings.binding;
        if let Some(binding) = binding.clone() {
            project
                .write()
                .server_integrations
                .insert(id.clone(), binding);
        } else {
            project.write().server_integrations.remove(&id);
        }
        let entry = crate::project::ExtensionSettings {
            enabled: true,
            dependencies: Default::default(),
            config: manifest.settings_config(
                &saved
                    .and_then(|s| s.0.peek().get(&read_key).cloned())
                    .unwrap_or_else(|| binding.map(|b| b.config).unwrap_or_default()),
            ),
        };
        project.write().client_extensions.insert(id.clone(), entry);
    });
    let client = ControlClient {
        project,
        ..original
    };
    use_context_provider(|| client);
    use_context_provider(|| {
        let mut catalog = ClientCatalog::default();
        catalog.installed.insert(
            id.clone(),
            acheflow_client::catalog::Installed {
                manifest: manifest.clone(),
                module,
                browser_auth: adapter,
            },
        );
        Rc::new(catalog)
    });
    let mut change_account = use_signal(|| false);
    let bound = project.read().server_integrations.contains_key(&id);
    let needs_sign_in = matches!(
        provider_state(original, &id).as_deref(),
        Some("needs_authorization" | "channel_mismatch")
    );
    let channel_setting = manifest.server_channel();
    let channel_setting_id = channel_setting.setting_id();
    let authorize = server_access::allows(P::ExtensionsRun) && (!bound || change_account());
    rsx! {div{class:"server-authorization",
        div{class:"extension-settings-group",h3{{tr("Server features")}}
            div{class:"extension-functions",for setting in manifest.settings.iter().filter(|s|!s.secret&&!s.hidden&&s.toggle).cloned(){crate::interaction::ExtensionSetting{extension:id.clone(),setting,local:true}}}
            div{class:"extension-fields",for setting in manifest.settings.iter().filter(|s|!s.secret&&!s.hidden&&!s.toggle&&!s.live_options&&Some(s.id.as_str())!=channel_setting_id&&!manifest.application_setup.as_ref().is_some_and(|setup|setup.settings.contains(&s.id))).cloned(){crate::interaction::ExtensionSetting{extension:id.clone(),setting,local:true}}}
        }
        if authorize {ClientAuthorization{id,name,server:true,on_server_saved:move |_|change_account.set(false)}}
        else {
            section {class:"server-setup-step server-setup-sign-in",
                h3 {{tr("1. Bot account")}}
                if let Some(binding) = project.read().server_integrations.get(&id) {
                    p {class:"form-help",{trf("Signed in as {0}", &[&binding.account_id])}}
                }
                if server_access::allows(P::ExtensionsRun){ActionButton{
                    class:if needs_sign_in {"primary"}else{"access-text-button"},onclick:move |_|change_account.set(true),
                    if needs_sign_in {{tr("Reconnect server account")}}else{{tr("Change server account")}}
                }}
                else{p{class:"form-help",{tr("Execution permission is required to authorize an account or start/stop collection.")}}}
            }
            server_account::ServerAccount{id:id.clone(),offer_authorization:false,live_settings:rsx! {
                for setting in manifest.settings.iter().filter(|setting| setting.live_options && !setting.hidden && !setting.secret).cloned() {
                    LiveSettingSelector {key:"{setting.id}",provider:id.clone(),setting}
                }
            }}
        }
    }}
}

#[component]
fn LiveSettingSelector(
    provider: String,
    setting: acheflow_extension_api::integration::Setting,
) -> Element {
    let client = use_context::<ControlClient>();
    let mut project = client.project;
    let (active, options) = {
        let state = client.state.read();
        let state = state
            .as_ref()
            .filter(|state| state.workspace_id.as_deref() == Some(project.read().id.as_str()));
        (
            state
                .and_then(|state| {
                    state
                        .channels
                        .iter()
                        .find(|channel| channel.extension_id == provider)
                })
                .filter(|channel| channel.stream_id.is_some())
                .map(|channel| channel.label.clone()),
            state
                .and_then(|state| {
                    state
                        .server_providers
                        .iter()
                        .find(|status| status.provider == provider)
                })
                .and_then(|status| status.setting_options.get(&setting.id))
                .cloned()
                .unwrap_or_default(),
        )
    };
    let current = project
        .read()
        .client_extensions
        .get(&provider)
        .and_then(|settings| settings.config.get(&setting.id))
        .cloned()
        .unwrap_or_default();
    let automatic = tr("Automatic").to_owned();
    let mut options = options
        .into_iter()
        .map(|option| {
            let label = if option.label.is_empty() {
                option.value.clone()
            } else {
                format!("{} · {}", option.label, option.value)
            };
            (label, option.value)
        })
        .collect::<Vec<_>>();
    options.insert(0, (automatic.clone(), String::new()));
    let value = options
        .iter()
        .find(|(_, value)| value == &current)
        .map_or_else(|| current.clone(), |(label, _)| label.clone());
    let titles = options
        .iter()
        .map(|(label, _)| label.clone())
        .collect::<Vec<_>>();
    let key = setting.id.clone();
    let extension = provider.clone();
    rsx! {
        div {class:"extension-settings-group",
            crate::extension_panel::PanelSelect {label:tr_text(&setting.label),value,options:titles,
                onselect:move |label:String| {
                    if let Some((_, value)) = options.iter().find(|(option, _)| option == &label) {
                        project.write().client_extensions.entry(extension.clone()).or_default().config.insert(key.clone(),value.clone());
                    }
                }}
            label {class:"field",span {{tr("Enter an ID manually (optional)")}}
                input {r#type:"text",maxlength:setting.max_length,value:current,
                    oninput:move |event| {
                        project.write().client_extensions.entry(provider.clone()).or_default()
                            .config.insert(setting.id.clone(),event.value().trim().to_owned());
                    }}
            }
            p {class:"form-help",{tr_text(&setting.help)}}
            if let Some(active) = active {
                p {class:"form-help",{trf("Currently following: {0}", &[&active])}}
            }
        }
    }
}
