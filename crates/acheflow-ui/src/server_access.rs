//! Device pairing, permissions and server-scoped authenticated requests.
#[cfg(not(target_arch = "wasm32"))]
mod browser_login;
mod identity;
mod server_membership;
mod users;
use crate::localization::{tr, trf};
use crate::project::Workspace;
use crate::server_settings::ActionButton;
use acheflow_media_api::access::{
    Device, Devices, InviteRequest, PairRequest, PairResponse, Permission as P, Session,
};
use dioxus_native::prelude::*;
pub(crate) use server_membership::NetworkMembership;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(crate) struct AccessState {
    pub session: Signal<Option<Session>>,
    pub error: Signal<String>,
}

impl AccessState {
    pub(crate) fn allows_all(&self, permissions: &[P]) -> bool {
        self.session.read().as_ref().is_some_and(|session| {
            permissions
                .iter()
                .all(|p| session.device.permissions.contains(p))
        })
    }
}
#[derive(Clone, Copy)]
pub(crate) struct UnverifiedSession(Signal<Option<String>>);

impl UnverifiedSession {
    pub(crate) fn identity(&self) -> Option<String> {
        self.0.read().clone()
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.read().is_some()
    }
}
#[cfg(target_arch = "wasm32")]
thread_local! {static TOKENS:std::cell::RefCell<std::collections::HashMap<String,String>>=Default::default();}

pub(crate) fn client() -> reqwest::Client {
    #[cfg(not(target_arch = "wasm32"))]
    {
        acheflow_client::access::client().expect("HTTP client")
    }
    #[cfg(target_arch = "wasm32")]
    {
        reqwest::Client::new()
    }
}
pub(crate) fn authorize(
    request: reqwest::RequestBuilder,
    endpoint: &str,
) -> Result<reqwest::RequestBuilder, String> {
    let request = request.header("x-acheflow-request", "1");
    #[cfg(not(target_arch = "wasm32"))]
    {
        acheflow_client::access::authorize(request, endpoint)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let request = request.fetch_credentials_same_origin();
        let base = base(endpoint)?;
        Ok(TOKENS.with(|tokens| match tokens.borrow().get(&base) {
            Some(token) => request.bearer_auth(token),
            None => request,
        }))
    }
}
pub(crate) fn request(
    method: reqwest::Method,
    endpoint: &str,
) -> Result<reqwest::RequestBuilder, String> {
    authorize(client().request(method, endpoint), endpoint)
}
#[cfg(target_arch = "wasm32")]
fn base(endpoint: &str) -> Result<String, String> {
    let url = url::Url::parse(endpoint).map_err(|_| "Invalid server address.")?;
    let path = url
        .path()
        .rsplit_once("/api/")
        .map(|(base, _)| base)
        .unwrap_or(url.path())
        .trim_end_matches('/');
    Ok(format!("{}{path}", url.origin().ascii_serialization()))
}
pub(crate) fn provide(project: Signal<Workspace>) {
    provide_session(project, restore_session);
}

pub(crate) async fn restore_session(endpoint: String) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::native_credentials::run(move || acheflow_client::access::restore(&endpoint))
            .await
            .err()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = endpoint;
        None
    }
}

pub(crate) fn provide_session<F>(
    project: Signal<Workspace>,
    restore: impl Fn(String) -> F + Copy + 'static,
) -> AccessState
where
    F: std::future::Future<Output = Option<String>> + 'static,
{
    let target = use_memo(move || crate::media::server_url(&project.read(), "/api/access/session"));
    provide_session_at(move || target.read().clone(), restore)
}

pub(crate) fn provide_monitor_session(endpoint: String) {
    provide_session_at(move || Ok(endpoint.clone()), restore_session);
}

fn provide_session_at<F>(
    target: impl Fn() -> Result<String, String> + 'static,
    restore: impl Fn(String) -> F + Copy + 'static,
) -> AccessState
where
    F: std::future::Future<Output = Option<String>> + 'static,
{
    let mut state = AccessState {
        session: use_signal(|| None),
        error: use_signal(String::new),
    };
    use_context_provider(|| state);
    let mut unverified = use_signal(|| None);
    use_context_provider(|| UnverifiedSession(unverified));
    use_resource(move || {
        let endpoint = target();
        state.session.set(None);
        unverified.set(None);
        async move {
            let Ok(endpoint) = endpoint else {
                return;
            };
            let storage_error = restore(endpoint.clone()).await;
            loop {
                let observed = state.session.peek().clone();
                let response = get_session(&endpoint).await;
                if *state.session.peek() != observed {
                    continue;
                }
                match response {
                    Ok(Some(session)) => {
                        if state.session.peek().as_ref() != Some(&session) {
                            state.session.set(Some(session));
                        }
                        if unverified.peek().is_some() {
                            unverified.set(None);
                        }
                        state.error.set(String::new());
                    }
                    Ok(None) => {
                        if state.session.peek().is_some() {
                            state.session.set(None);
                        }
                        if unverified.peek().is_some() {
                            unverified.set(None);
                        }
                        state.error.set(storage_error.clone().unwrap_or_default());
                    }
                    Err(error) => {
                        if !error.unavailable {
                            unverified.set(None);
                        } else if let Some(identity) =
                            state.session.peek().as_ref().and_then(session_identity)
                        {
                            unverified.set(Some(identity));
                        }
                        if state.session.peek().is_some() {
                            state.session.set(None);
                        }
                        state.error.set(error.message);
                    }
                }
                crate::scene_preview::pause(2000).await;
            }
        }
    });
    state
}

pub(crate) fn identity() -> Option<String> {
    try_consume_context::<AccessState>()
        .and_then(|state| state.session.read().as_ref().and_then(session_identity))
}
fn session_identity(session: &Session) -> Option<String> {
    serde_json::to_string(session).ok()
}
pub(crate) fn allows(permission: P) -> bool {
    allows_all(&[permission])
}

pub(crate) fn allows_all(permissions: &[P]) -> bool {
    try_consume_context::<AccessState>().is_some_and(|state| state.allows_all(permissions))
}

#[derive(Clone, Copy)]
pub(crate) struct HostedInterface(pub bool);

pub(crate) fn hosted_interface() -> bool {
    try_consume_context::<HostedInterface>().is_some_and(|mode| mode.0)
}

pub(crate) fn local_draft() -> bool {
    !hosted_interface()
        && !try_consume_context::<AccessState>()
            .is_some_and(|access| access.session.read().is_some())
}

pub(crate) fn section_allowed(permissions: &[P]) -> bool {
    local_draft() || permissions.iter().copied().any(allows)
}

pub(crate) fn workspace_editor_visible() -> bool {
    local_draft() || allows_all(&P::WORKSPACE_MANAGEMENT)
}
pub(crate) async fn decode<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, String> {
    let status = response.status();
    if !status.is_success() {
        let value: serde_json::Value = response.json().await.unwrap_or_default();
        return Err(value["error"]["message"]
            .as_str()
            .unwrap_or("Server access request failed.")
            .into());
    }
    response
        .json()
        .await
        .map_err(|_| "Invalid server access response.".into())
}
pub(crate) async fn get<T: serde::de::DeserializeOwned>(endpoint: &str) -> Result<T, String> {
    decode(
        request(reqwest::Method::GET, endpoint)?
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
            .map_err(|_| "Cannot reach the server.")?,
    )
    .await
}
pub(crate) struct SessionProbeError {
    message: String,
    unavailable: bool,
}

pub(crate) async fn get_session(endpoint: &str) -> Result<Option<Session>, SessionProbeError> {
    let response = request(reqwest::Method::GET, endpoint)
        .map_err(|message| SessionProbeError {
            message,
            unavailable: false,
        })?
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| SessionProbeError {
            message: "Cannot reach the server.".into(),
            unavailable: true,
        })?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let status = response.status();
    // A successful header with an unreadable body cannot verify the session.
    let unavailable = status.is_success() || status.is_server_error();
    decode(response)
        .await
        .map(Some)
        .map_err(|message| SessionProbeError {
            message,
            unavailable,
        })
}
pub(crate) async fn pair_device(
    endpoint: &str,
    code: String,
    name: String,
    expected_server: Option<&str>,
) -> Result<Session, String> {
    pair(
        endpoint,
        code,
        name,
        expected_server,
        expected_server.is_some(),
    )
    .await
}

pub(crate) async fn pair_monitor(endpoint: &str, code: String, name: String) -> Result<(), String> {
    pair(endpoint, code, name, None, true).await.map(|_| ())
}

pub(crate) fn validate_pairing_transport(endpoint: &str) -> Result<(), String> {
    let url = url::Url::parse(endpoint).map_err(|_| "Invalid server address.")?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback)) {
        return Err("Open the server through trusted HTTPS before pairing.".into());
    }
    Ok(())
}

async fn pair(
    endpoint: &str,
    code: String,
    name: String,
    expected_server: Option<&str>,
    bearer: bool,
) -> Result<Session, String> {
    validate_pairing_transport(endpoint)?;
    let request = if bearer {
        client().post(endpoint).header("x-acheflow-request", "1")
    } else {
        request(reqwest::Method::POST, endpoint)?
    };
    #[cfg(target_arch = "wasm32")]
    let request = if bearer {
        request.fetch_credentials_omit()
    } else {
        request
    };
    let paired: PairResponse = decode(
        request
            .header(
                "x-acheflow-client",
                if bearer { "bearer" } else { "native" },
            )
            .json(&PairRequest { code, name })
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .map_err(|_| "Cannot pair with this server.")?,
    )
    .await?;
    if expected_server.is_some_and(|id| id != paired.session.server_id) {
        return Err("The coordinator identity does not match the saved server.".into());
    }
    if let Some(token) = paired.token {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let endpoint = endpoint.to_owned();
            crate::native_credentials::run(move || {
                acheflow_client::access::remember(&endpoint, &token)
            })
            .await?;
        }
        #[cfg(target_arch = "wasm32")]
        TOKENS.with(|tokens| {
            tokens
                .borrow_mut()
                .insert(base(endpoint).unwrap_or_default(), token)
        });
    }
    Ok(paired.session)
}

#[derive(Clone, Copy)]
enum Role {
    Viewer,
    Chat,
    Moderator,
    Scenes,
    Relay,
    Operator,
    Administrator,
}
impl Role {
    const ALL: [Self; 7] = [
        Self::Viewer,
        Self::Chat,
        Self::Moderator,
        Self::Scenes,
        Self::Relay,
        Self::Operator,
        Self::Administrator,
    ];
    fn title(self) -> &'static str {
        match self {
            Self::Viewer => "Viewer",
            Self::Chat => "Chat",
            Self::Moderator => "Moderator",
            Self::Scenes => "Scene operator",
            Self::Relay => "Relay operator",
            Self::Operator => "Operator",
            Self::Administrator => "Administrator",
        }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Viewer => "Watch the studio, chat and interactive activity.",
            Self::Chat => "Read chat and send replies.",
            Self::Moderator => "Reply, delete messages and time out users.",
            Self::Scenes => "Use scene controls and watch the studio.",
            Self::Relay => "Configure and control Relay.",
            Self::Operator => "Manage scenes, live output and extensions.",
            Self::Administrator => "Full control, including device access.",
        }
    }
    fn grants(self) -> BTreeSet<P> {
        match self {
            Self::Viewer => [P::LiveMode, P::StudioView, P::InteractiveView, P::ChatRead]
                .into_iter()
                .collect(),
            Self::Moderator => [
                P::ModerationMode,
                P::ChatRead,
                P::ChatSend,
                P::ChatDelete,
                P::UserTimeout,
            ]
            .into_iter()
            .collect(),
            Self::Chat => [P::ModerationMode, P::ChatRead, P::ChatSend]
                .into_iter()
                .collect(),
            Self::Scenes => [P::LiveMode, P::StudioView, P::ScenesManage]
                .into_iter()
                .collect(),
            Self::Relay => [P::RelayMode, P::StudioView, P::RelayManage]
                .into_iter()
                .collect(),
            Self::Operator => [
                P::LiveMode,
                P::RelayMode,
                P::ModerationMode,
                P::StudioView,
                P::InteractiveView,
                P::ChatRead,
                P::ChatSend,
                P::ServerChatSend,
                P::ScenesManage,
                P::MediaManage,
                P::WorkspaceManage,
                P::InteractiveManage,
                P::RelayManage,
                P::AudioMonitor,
                P::ExtensionsConfigure,
                P::ExtensionsRun,
                P::ExtensionsUpload,
            ]
            .into_iter()
            .collect(),
            Self::Administrator => P::BOOTSTRAP.into_iter().collect(),
        }
    }
}
fn role_name(grants: &BTreeSet<P>) -> &'static str {
    Role::ALL
        .into_iter()
        .find(|role| role.grants() == *grants)
        .map(Role::title)
        .unwrap_or("Custom access")
}
#[derive(Clone)]
struct ReadyInvitation {
    code: String,
    role: &'static str,
    permission_count: usize,
}

#[component]
fn RolePicker(mut grants: Signal<BTreeSet<P>>, available: BTreeSet<P>, busy: bool) -> Element {
    rsx! {div {class:"access-role-list",role:"group","aria-label":tr("Invitation role"),
        for role in Role::ALL.into_iter().filter(|r|r.grants().is_subset(&available)) {
            ActionButton {class:if *grants.read()==role.grants(){"access-role selected"}else{"access-role"},pressed:Some(*grants.read()==role.grants()),disabled:busy,onclick:move |_|grants.set(role.grants()),
                span {class:"access-radio","aria-hidden":"true"}
                span {class:"access-role-copy",strong {{tr(role.title())}}span {{tr(role.description())}}}
            }
        }
    }}
}
const PERMISSION_GROUPS: [(&str, &[P]); 8] = [
    ("Project view permissions", &P::MODES),
    (
        "Live and studio",
        &[
            P::StudioView,
            P::AudioMonitor,
            P::ScenesManage,
            P::MediaManage,
            P::WorkspaceManage,
        ],
    ),
    ("Relay mode", &[P::RelayManage]),
    (
        "Chat and moderation",
        &[
            P::ChatRead,
            P::ChatSend,
            P::ServerChatSend,
            P::ChatDelete,
            P::UserTimeout,
        ],
    ),
    ("Team chat", &[P::TeamChatRead, P::TeamChatSend]),
    ("Interactive", &[P::InteractiveView, P::InteractiveManage]),
    (
        "Extensions",
        &[
            P::ExtensionsConfigure,
            P::ExtensionsRun,
            P::ExtensionsUpload,
            P::ExtensionsInstall,
        ],
    ),
    (
        "Administration",
        &[P::AccessManage, P::ServerConfigure, P::ServerLogsRead],
    ),
];

#[cfg(test)]
#[test]
fn invitation_editor_includes_every_device_permission_once() {
    let listed: Vec<_> = PERMISSION_GROUPS
        .iter()
        .flat_map(|(_, grants)| grants.iter().copied())
        .collect();
    assert_eq!(listed.len(), P::ALL.len());
    assert_eq!(
        listed.into_iter().collect::<BTreeSet<_>>(),
        P::ALL.into_iter().collect()
    );
}

#[component]
fn PermissionEditor(
    mut grants: Signal<BTreeSet<P>>,
    available: BTreeSet<P>,
    busy: bool,
) -> Element {
    rsx! {div {class:"access-permissions",for (label,permissions) in PERMISSION_GROUPS {if permissions.iter().any(|p|available.contains(p)) {div {class:"access-permission-group",h4 {{tr(label)}}
        for permission in permissions.iter().copied().filter(|p|available.contains(p)) {
            ActionButton {class:if grants.read().contains(&permission){"access-permission selected"}else{"access-permission"},pressed:Some(grants.read().contains(&permission)),disabled:busy,onclick:move |_|{let mut values=grants.write();if !values.remove(&permission){values.insert(permission);}},
                span {class:"access-check","aria-hidden":"true",if grants.read().contains(&permission){"✓"}}
                span {{tr(permission.label())}}
            }
        }
    }}}
    for permission in available.iter().copied().filter(|p|!P::ALL.contains(p)){
        ActionButton {class:"access-permission",pressed:Some(grants.read().contains(&permission)),disabled:busy,onclick:move |_|{let mut values=grants.write();if !values.remove(&permission){values.insert(permission);}},
        span {class:"access-check",if grants.read().contains(&permission){"✓"}} {permission.id().to_owned()}}
    }
    }}
}

#[component]
pub(crate) fn Panel(
    project: Signal<Workspace>,
    #[props(default)] compact: bool,
    #[props(default = "Devices")] section: &'static str,
) -> Element {
    let mut state = use_context::<AccessState>();
    let clipboard = try_consume_context::<crate::live_client::LiveClient>();
    let mut name = use_signal(|| {
        if cfg!(target_arch = "wasm32") {
            "Browser".to_owned()
        } else {
            "Desktop".to_owned()
        }
    });
    let mut code = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut invitation = use_signal(|| None::<ReadyInvitation>);
    let mut copied = use_signal(|| false);
    let mut show_code = use_signal(|| false);
    let mut advanced = use_signal(|| false);
    let mut participant = use_signal(String::new);
    let mut participant_names = use_signal(std::collections::BTreeMap::<String, String>::new);
    let mut devices = use_signal(Vec::<Device>::new);
    let mut grants = use_signal(|| Role::Viewer.grants());
    let endpoint = use_memo(move || crate::media::server_url(&project.read(), "/api/access"));
    let identity = use_memo(move || {
        state.session.read().as_ref().map(|s| {
            (
                s.server_id.clone(),
                s.device.id.clone(),
                s.device.permissions.clone(),
                s.user.id.clone(),
            )
        })
    });
    use_effect(move || {
        let identity = identity();
        let available = identity.as_ref().map(|s| s.2.clone()).unwrap_or_default();
        grants.set(
            Role::Viewer
                .grants()
                .intersection(&available)
                .copied()
                .collect(),
        );
        participant.set(String::new());
        invitation.set(None);
        code.set(String::new());
        error.set(String::new());
        busy.set(false);
        advanced.set(false);
        copied.set(false);
        show_code.set(false);
    });
    use_resource(move || {
        let target = endpoint();
        let identity = identity();
        async move {
            devices.set(vec![]);
            if !identity
                .as_ref()
                .is_some_and(|s| s.2.contains(&P::AccessManage))
            {
                return;
            }
            let Ok(target) = target else {
                return;
            };
            loop {
                if let Ok(result) = get::<Devices>(&format!("{target}/devices")).await {
                    participant_names.set(result.participant_names);
                    devices.set(result.devices);
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });
    let session = state.session.read().clone();
    let available = session
        .as_ref()
        .map(|s| s.device.permissions.clone())
        .unwrap_or_default();
    let administrator = available.contains(&P::AccessManage);
    let current_id = session
        .as_ref()
        .map(|s| s.device.id.clone())
        .unwrap_or_default();
    let warning = if !error.read().is_empty() {
        error.read().clone()
    } else {
        state.error.read().clone()
    };
    let mut connect = move |_: ()| {
        if *busy.peek() {
            return;
        }
        let target = endpoint();
        let secret = code.peek().trim().to_owned();
        let device_name = name.peek().clone();
        busy.set(true);
        error.set(String::new());
        code.set(String::new());
        spawn(async move {
            let result = match target.clone() {
                Ok(target) => {
                    pair_device(&format!("{target}/pair"), secret, device_name, None).await
                }
                Err(e) => Err(e),
            };
            if endpoint.peek().as_ref() != target.as_ref() {
                return;
            }
            match result {
                Ok(session) => state.session.set(Some(session)),
                Err(e) => error.set(e),
            }
            busy.set(false);
        });
    };
    let disconnect = move |_: ()| {
        let target = endpoint();
        let actor = identity();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let target = target.clone()?;
                let response = request(reqwest::Method::POST, &format!("{target}/logout"))?
                    .json(&serde_json::json!({}))
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|_| "Cannot disconnect this device.")?;
                if !response.status().is_success() {
                    return Err("Cannot disconnect this device.".to_owned());
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let target = target.clone();
                    crate::native_credentials::run(move || {
                        acheflow_client::access::forget(&target)
                    })
                    .await?;
                }
                #[cfg(target_arch = "wasm32")]
                TOKENS.with(|tokens| {
                    tokens
                        .borrow_mut()
                        .remove(&base(&target).unwrap_or_default())
                });
                Ok::<_, String>(())
            }
            .await;
            if endpoint.peek().as_ref() != target.as_ref() || *identity.peek() != actor {
                return;
            }
            match result {
                Ok(()) => state.session.set(None),
                Err(e) => error.set(e),
            }
            busy.set(false);
        });
    };
    let create = move |_: ()| {
        if *busy.peek() {
            return;
        }
        let target = endpoint();
        let actor = identity();
        let participant_name = participant.peek().trim().to_owned();
        if !valid_participant_name(&participant_name) {
            return;
        }
        let selected = grants.peek().clone();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let url = format!("{}/invitations", target.clone()?);
                decode::<acheflow_media_api::access::Invitation>(
                    request(reqwest::Method::POST, &url)?
                        .json(&InviteRequest {
                            participant_name: Some(participant_name),
                            permissions: selected.clone(),
                        })
                        .timeout(std::time::Duration::from_secs(10))
                        .send()
                        .await
                        .map_err(|_| "Cannot create an invitation.")?,
                )
                .await
            }
            .await;
            if endpoint.peek().as_ref() != target.as_ref() || *identity.peek() != actor {
                return;
            }
            match result {
                Ok(result) => {
                    invitation.set(Some(ReadyInvitation {
                        code: result.code,
                        role: role_name(&selected),
                        permission_count: selected.len(),
                    }));
                    copied.set(false);
                    show_code.set(false);
                }
                Err(e) => error.set(e),
            }
            busy.set(false);
        });
    };
    let mut revoke = move |id: String| {
        let target = endpoint();
        let actor = identity();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let url = format!("{}/devices/{id}", target.clone()?);
                let response = request(reqwest::Method::DELETE, &url)?
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|_| "Cannot revoke device access.")?;
                if !response.status().is_success() {
                    return Err("Cannot revoke device access.".to_owned());
                }
                Ok::<_, String>(())
            }
            .await;
            if endpoint.peek().as_ref() != target.as_ref() || *identity.peek() != actor {
                return;
            }
            match result {
                Ok(()) => {
                    devices.write().retain(|d| d.id != id);
                    if state
                        .session
                        .peek()
                        .as_ref()
                        .is_some_and(|s| s.device.id == id)
                    {
                        state.session.set(None);
                    }
                }
                Err(e) => error.set(e),
            }
            busy.set(false);
        });
    };
    if !matches!(section, "Devices" | "Participants") {
        return rsx! {};
    }
    rsx! {div {class:"access-page",
        if section=="Devices" {if let Some(session)=session.as_ref() {
            div {class:"access-current",span {class:"access-device-icon","aria-hidden":"true","◈"}div {strong {"{session.device.name} ({session.user.name})"}p {if session.device.id=="owner"{{tr("This computer owns the server.")}}else{{tr("This device is connected to the server.")}}}}
                span {class:"access-role-badge",{tr(role_name(&session.device.permissions))}}
                if session.device.id!="owner" {ActionButton {class:"access-text-button",disabled:busy(),onclick:disconnect,{tr("Disconnect")}}}
            }
        } else {
            section {class:"access-card access-connect-card",div {class:"access-card-heading",span {class:"access-connect-icon","aria-hidden":"true","↔"}h3 {{tr("Connect this device")}}p {{tr("Enter a device link from your profile, or an invitation from an administrator.")}}}
                div {class:"access-connect-form","data-text-submit":"",onsubmit:move |event|{event.prevent_default();if !busy() && !code.peek().is_empty(){connect(());}},
                    label {class:"field",span {{tr("Device name")}}input {r#type:"text",maxlength:80,value:name(),disabled:busy(),oninput:move|e|name.set(e.value())}}
                    label {class:"field",span {{tr("Invitation or device-link code")}}input {r#type:"password",autocomplete:"off",maxlength:64,placeholder:tr("Paste your invitation code"),value:code(),disabled:busy(),oninput:move|e|code.set(e.value()),onkeydown:move|event|{if event.key()==Key::Named(NamedKey::Enter) && !code.peek().is_empty(){event.prevent_default();connect(());}}}}
                    ActionButton {id:"access-connect",class:"primary",disabled:busy() || code.read().is_empty(),onclick:connect,if busy(){{tr("Connecting…")}}else{{tr("Connect device")}}}
                }
                p {class:"access-footnote",{tr("Invitations are private, work once and expire after 10 minutes.")}}
            }
        }
        if session.is_some() {identity::Identity {project}}}
        if !warning.is_empty(){div {class:"access-error",role:"alert","{warning}"}}
        if administrator && section=="Participants" {
            if let (Ok(url),Some(actor))=(endpoint(),session.as_ref()){
                users::Directory {key:"{url}-{actor.server_id}-{actor.device.id}-{available:?}",url,actor:actor.clone()}
            }
            section {class:"access-card access-participants-card",div {class:"access-card-heading",h3 {{tr("Invite a participant")}}p {{tr("Create a separate profile for someone else. Choose their access below.")}}}
                if let Some(ready)=invitation.read().clone() {
                    div {class:"access-invitation-ready",span {class:"access-ready-icon","aria-hidden":"true","✓"}h4 {{tr("Your invitation is ready")}}
                        p {{trf("{0} · {1} permissions", &[&tr(ready.role), &ready.permission_count])}}
                        div {class:"access-invitation-code",input {r#type:if show_code(){"text"}else{"password"},readonly:true,value:ready.code.clone(),"aria-label":tr("One-time invitation code")}
                            ActionButton {class:"access-text-button",onclick:move |_|show_code.set(!show_code()),if show_code(){{tr("Hide")}}else{{tr("Show")}}}
                        }
                        ActionButton {class:"primary access-copy",onclick:move |_|{let value=invitation.peek().as_ref().map(|v|v.code.clone());if let Some(value)=value {spawn(async move {if let Some(client)=clipboard {if client.copy_text(value).await {copied.set(true);}}else{error.set("Select the code to copy it.".into());}});}},if copied(){{tr("Copied ✓")}}else{{tr("Copy invitation")}}}
                        p {class:"access-footnote",{tr("One use. Expires 10 minutes after creation.")}}
                        ActionButton {class:"access-text-button",onclick:move |_|{participant.set(String::new());invitation.set(None);},{tr("Create another invitation")}}
                    }
                } else {
                    div {class:"access-connect-form",
                        label {class:"field",span {{tr("Participant name")}}input {r#type:"text",maxlength:80,value:participant(),disabled:busy(),oninput:move|e|participant.set(e.value())}}
                        if participant.read().trim().len()>80 {p {class:"access-error",{tr("Enter a name of at most 80 bytes.")}}}
                    }
                    RolePicker {grants,available:available.clone(),busy:busy()}
                    div {class:"access-custom",ActionButton {class:"access-custom-toggle",expanded:Some(advanced()),disabled:busy(),onclick:move |_|advanced.set(!advanced()),span {{tr("Customize permissions")}}span {class:"access-custom-count",{trf("{0} selected", &[&grants.read().len()])}}span {"aria-hidden":"true",if advanced(){"−"}else{"+"}}}
                        if advanced(){p {class:"form-help",{tr("Mode access does not grant control. Select the actions this participant needs.")}}PermissionEditor {grants,available:available.clone(),busy:busy()}}
                    }
                    div {class:"access-invite-footer",ActionButton {id:"access-create-invitation",class:"primary",disabled:busy() || grants.read().is_empty() || !valid_participant_name(participant.read().trim()),onclick:create,if busy(){{tr("Creating…")}}else{{tr("Create invitation")}}}p {{tr("Private · single use · 10 minutes")}}}
                }
            }
        }
        if administrator && section=="Devices" && !compact {
            section {class:"access-card access-devices-card",div {class:"access-card-heading access-devices-heading",div {h3 {{tr("Connected devices")}}}span {class:"access-device-count","{devices.read().len()}"}}
                if devices.read().is_empty(){p {class:"access-devices-note",{tr("No connected devices to manage.")}}}
                for device in devices.read().clone(){div {class:"access-device-row",span {class:"access-device-avatar","aria-hidden":"true","◈"}div {class:"access-device-copy",strong {"{device.name}" if let Some(person)=participant_names.read().get(&device.user_id) {" ({person})"}}p {{tr(role_name(&device.permissions))}}if device.id==current_id {span {class:"access-this-device",{tr("This device")}}}}
                    ActionButton {class:"access-revoke",disabled:busy() || !device.permissions.is_subset(&available),onclick:move |_|revoke(device.id.clone()),{tr("Remove")}}
                }}
                if !devices.read().is_empty() {
                    p {class:"access-devices-note",{tr("Removing a device ends its access to this server.")}}
                }
            }
        }
    }}
}

fn valid_participant_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && !name.chars().any(char::is_control)
}
