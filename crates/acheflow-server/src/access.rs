//! Device authentication is required even for requests arriving over loopback.
mod anchor_transport;
mod browser_login;
mod catalog;
mod direct_actions;
mod directory_quorum;
mod discovery;
pub(crate) mod jobs;
mod packages;
mod peer_messages;
mod peer_subscriptions;
mod personal_accounts;
mod policy;
mod project_events;
mod project_transfer;
pub(crate) mod quorum_relay;
mod registry;
mod remote_chat;
mod routing;
mod server_accounts;
mod server_membership;
mod workspace_quorum;
use acheflow_media_api::{
    access::{
        AccessDirectory, DeviceLimits, Devices, InviteRequest, PairRequest, Permission as P,
        ProfileRequest, UserAccess,
    },
    control::ControlRequest,
};
use axum::{
    Extension, Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
pub(crate) use policy::Principal;
use registry::{Error, Registry};
use std::{collections::BTreeSet, net::SocketAddr, path::PathBuf, sync::Arc};

const COOKIE: &str = "__Host-acheflow_session";
pub(crate) struct Access {
    registry: Registry,
    host: Arc<crate::control::ControlHost>,
    origins: BTreeSet<String>,
    account_checks: tokio::sync::Semaphore,
    monitor_slots: Arc<tokio::sync::Semaphore>,
    membership_link: server_membership::Link,
    directory_quorum_root: PathBuf,
    workspace_quorum_root: PathBuf,
    workspace_authority: workspace_quorum::Authority,
    directory_recovery: directory_quorum::recovery::RecoveryInbox,
    directory_writer: directory_quorum::managed::Writer,
    anchor_transport: anchor_transport::Transport,
    quorum_relay: quorum_relay::Mailbox<crate::quorum::relay::Signed<crate::quorum::relay::Packet>>,
    replication_relay: quorum_relay::Mailbox<crate::quorum::replication::SealedFrame>,
    project_copies: project_transfer::Copies,
    rules: jobs::Rules,
    remote_chat: remote_chat::Network,
    package_checks: Arc<tokio::sync::Semaphore>,
}
#[derive(Clone)]
pub(crate) struct MonitorGrant {
    _slot: Arc<tokio::sync::OwnedSemaphorePermit>,
}

#[derive(Clone)]
pub(crate) struct DeviceGrant {
    access: Arc<Access>,
    session: acheflow_media_api::access::Session,
}

impl DeviceGrant {
    pub(crate) fn for_target(
        &self,
        project: acheflow_media_api::server_workspace::ProjectId,
    ) -> Option<Principal> {
        self.access
            .registry
            .for_target(&self.session, project, now())
            .ok()
            .map(Principal)
    }
    // Wake idle subscriptions on ACL commits and recheck after each awaited
    // chunk. A frame queued before revocation must not escape afterwards.
    fn guard(&self, body: Body, permissions: &'static [P]) -> Body {
        use futures_util::StreamExt;
        let changes = self.access.registry.changes.subscribe();
        let state = (self.clone(), changes, body.into_data_stream());
        Body::from_stream(futures_util::stream::unfold(
            state,
            move |(grant, mut changes, mut stream)| async move {
                loop {
                    let allowed = || grant.current().is_some_and(|p| p.all(permissions));
                    if !allowed() {
                        return None;
                    }
                    tokio::select! {
                        result=changes.changed()=>{result.ok()?;},
                        data=stream.next()=>{
                            let data=data?;
                            if !allowed(){return None;}
                            return Some((data,(grant,changes,stream)))
                        }
                    }
                }
            },
        ))
    }
    pub(crate) fn current(&self) -> Option<Principal> {
        self.access
            .registry
            .current(&self.session, now())
            .ok()
            .map(Principal)
    }
}

impl Access {
    pub(crate) fn publish_acl(
        &self,
        dry_run: bool,
        acl: crate::contributions::Acl,
        defs: &[crate::PermissionDefinition],
    ) -> Result<(), String> {
        self.registry.publish_acl(dry_run, acl, defs)
    }

    /// Called by the trusted host with the installed package identity.
    pub fn register_permissions(
        &self,
        definitions: Vec<crate::PermissionDefinition>,
    ) -> Result<(), String> {
        self.registry
            .register_permissions(definitions)
            .map_err(|e| e.1.to_string())
    }
    pub fn server_id(&self) -> String {
        self.registry.server_id()
    }
    pub fn open(
        path: PathBuf,
        host: Arc<crate::control::ControlHost>,
    ) -> Result<Arc<Self>, String> {
        let package_root = path.with_extension("packages");
        let directory_quorum_root = path.with_extension("directory-raft");
        let workspace_quorum_root = path.with_extension("workspace-raft");
        let project_copies = project_transfer::Copies::new(path.with_extension("project-copies"));
        let remote_chat = remote_chat::Network::new(path.with_extension("remote-chat"));
        let registry = Registry::open(path).map_err(|e| e.1.to_owned())?;
        registry.attach(&host);
        let origins = std::env::var("ACHEFLOW_UI_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| url::Url::parse(v).map(|url| url.origin().ascii_serialization()))
            .collect::<Result<_, _>>()
            .map_err(|_| "Invalid UI origin.".to_owned())?;
        if !host.infrastructure_only {
            let package_store = Arc::new(acheflow_client::package::Store::open(
                package_root,
                acheflow_extension_api::parts::ExecutionHost::Server,
            )?);
            for package in package_store.installed()? {
                host.replace_package(package);
            }
            *host.packages.lock().unwrap() = Some(package_store);
        }
        let access = Arc::new(Self {
            registry,
            package_checks: Arc::new(tokio::sync::Semaphore::new(1)),
            host,
            origins,
            account_checks: tokio::sync::Semaphore::new(2),
            monitor_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            membership_link: server_membership::Link::new()?,
            directory_quorum_root,
            workspace_quorum_root,
            workspace_authority: Default::default(),
            directory_recovery: Default::default(),
            directory_writer: Default::default(),
            anchor_transport: anchor_transport::Transport::new()?,
            quorum_relay: Default::default(),
            replication_relay: Default::default(),
            project_copies,
            rules: Default::default(),
            remote_chat,
        });
        access.host.providers.attach_access(Arc::downgrade(&access));
        access.host.runtime.attach_access(Arc::downgrade(&access));
        access.host.refresh_catalog()?;
        Ok(access)
    }
    pub fn routes(self: &Arc<Self>) -> Router {
        let network = Router::new()
            .route("/api/projects", post(projects))
            .merge(browser_login::routes())
            .route("/api/access/pair", post(pair))
            .route("/api/access/contributions", get(contributions))
            .route("/api/access/session", get(session))
            .route("/api/access/invitations", post(invite))
            .route("/api/access/link-invitations", post(link_invite))
            .route("/api/access/my-devices", get(my_devices))
            .route("/api/access/profile", put(profile))
            .route("/api/access/devices", get(devices))
            .route("/api/access/devices/{id}", delete(revoke).put(set_limits))
            .route("/api/access/links", get(list_links).post(change_link))
            .route("/api/access/roles", post(change_role))
            .route("/api/access/users", get(directory).post(create_user))
            .route(
                "/api/access/users/{id}",
                put(update_user).delete(remove_user),
            )
            .route("/api/access/users/{id}/invitations", post(user_invite))
            .merge(server_membership::routes())
            .merge(anchor_transport::routes())
            .merge(quorum_relay::routes())
            .merge(project_events::routes())
            .merge(peer_messages::routes())
            .merge(peer_subscriptions::routes())
            .route("/api/access/logout", post(logout));
        if self.host.infrastructure_only {
            return network.with_state(self.clone());
        }
        network
            .route(jobs::PATH, post(jobs::list))
            .route(jobs::HOSTS, post(jobs::hosts))
            .route(jobs::RECONCILE, post(jobs::reconcile))
            .route(
                jobs::RULES,
                post(jobs::control).layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
            )
            .route(routing::RECEIPT, post(routing::receipt))
            .route(
                routing::PATH,
                post(routing::handle).layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
            )
            .route(discovery::PATH, post(discovery::handle))
            .route(catalog::PATH, post(catalog::handle))
            .route(
                anchor_transport::media::PATH,
                post(anchor_transport::media::frame),
            )
            .route(catalog::PREVIEW, post(catalog::preview))
            .route(catalog::STOP, post(catalog::stop))
            .merge(project_transfer::routes())
            .merge(remote_chat::routes())
            .route(
                "/api/extensions/server-providers",
                get(server_accounts::catalog),
            )
            .route(
                "/api/extensions/server-providers/{provider}/module",
                get(server_accounts::module),
            )
            .route(
                "/api/access/actions/authorize",
                post(direct_actions::authorize),
            )
            .route("/api/extensions/packages", get(packages::list))
            .route(
                "/api/extensions/packages/stage",
                post(packages::stage).layer(axum::extract::DefaultBodyLimit::max(
                    acheflow_client::package::MAX_ARCHIVE_BYTES,
                )),
            )
            .route("/api/extensions/packages/install", post(packages::install))
            .route("/api/extensions/packages/remove", post(packages::remove))
            .route("/api/extensions/packages/allow", post(packages::allow))
            .route(
                "/api/access/personal-send/{workspace}/{provider}/{channel}",
                post(personal_accounts::retired),
            )
            .route(
                "/api/access/personal-accounts/{workspace}",
                get(personal_accounts::list),
            )
            .route(
                "/api/access/personal-accounts/{workspace}/{provider}",
                post(personal_accounts::retired).delete(personal_accounts::disconnect),
            )
            .route(
                "/api/access/server-accounts/{provider}",
                get(server_accounts::settings)
                    .post(server_accounts::connect)
                    .put(server_accounts::configure)
                    .delete(server_accounts::disconnect),
            )
            .with_state(self.clone())
    }
    pub fn protect(self: &Arc<Self>, app: Router) -> Router {
        app.layer(middleware::from_fn_with_state(self.clone(), authorize))
    }

    pub(crate) async fn sync_server_membership(self: Arc<Self>, shutdown: crate::Shutdown) {
        if self.host.infrastructure_only {
            tokio::join!(
                server_membership::sync(self.clone(), shutdown.clone()),
                anchor_transport::sync(self, shutdown),
            );
            return;
        }
        tokio::join!(
            server_membership::sync(self.clone(), shutdown.clone()),
            server_membership::sync_shared_chat(self.clone(), shutdown.clone()),
            project_events::sync(self.clone(), shutdown.clone()),
            anchor_transport::sync(self.clone(), shutdown.clone()),
            remote_chat::sync(self, shutdown),
        );
    }

    pub(crate) async fn sync_directory_quorum(self: Arc<Self>, shutdown: crate::Shutdown) {
        if self.host.infrastructure_only {
            return directory_quorum::sync(self, shutdown).await;
        }
        tokio::join!(
            directory_quorum::sync(self.clone(), shutdown.clone()),
            workspace_quorum::sync(self, shutdown),
        );
    }

    pub(crate) fn shared_workspace_rules(
        &self,
        workspace: &acheflow_media_api::workspace::Workspace,
    ) -> acheflow_media_api::server_workspace::SharedExecutorRules {
        let Some(group) = self.registry.workspace_group(&workspace.id) else {
            return workspace.executor_rules.clone();
        };
        self.workspace_authority
            .cached_rules(&group, &workspace.project_id)
    }

    pub(crate) async fn claim_chat_collector(
        &self,
        request: acheflow_media_api::server_membership::ChatCollectorRequest,
    ) -> Result<Option<acheflow_media_api::server_membership::ChatCollectorLease>, String> {
        server_membership::request_chat_collector(self, request)
            .await
            .map_err(|error| error.1.into())
    }

    pub(crate) fn share_chat(
        &self,
        workspace_id: &str,
        assignment: &acheflow_media_api::server_membership::ChatCollectorRequest,
        event: acheflow_media_api::server_membership::SharedChatEvent,
    ) {
        server_membership::share_chat(self, workspace_id, assignment, event);
    }

    pub(crate) fn queue_project_event(
        &self,
        workspace_id: &str,
        input: acheflow_media_api::project_events::EventInput,
    ) {
        if let Err(error) = project_events::queue(self, workspace_id, input) {
            eprintln!("Could not queue project observation: {}", error.1);
        }
    }

    pub(crate) fn stage_project_event(
        &self,
        workspace_id: &str,
        input: acheflow_media_api::project_events::EventInput,
    ) -> Result<(), String> {
        project_events::queue(self, workspace_id, input).map_err(|error| {
            let code = match error.status() {
                400 => "invalid_argument",
                403 => "forbidden",
                _ => "unavailable",
            };
            format!("{code}: {}", error.1)
        })
    }

    pub(crate) fn remote_chat_senders(
        &self,
        workspace: &str,
        project: &acheflow_media_api::server_workspace::ProjectId,
    ) -> Vec<acheflow_media_api::control::ChatSender> {
        remote_chat::directory(self, workspace, project)
    }

    pub(crate) fn queue_remote_chat(
        &self,
        actor: Option<&acheflow_media_api::access::Session>,
        workspace: &str,
        project_id: &acheflow_media_api::server_workspace::ProjectId,
        send: acheflow_media_api::remote_chat::SendRequest,
    ) -> Result<bool, String> {
        remote_chat::queue(self, actor, workspace, project_id, send)
    }

    pub(crate) fn queue_remote_interaction(
        &self,
        actor: Option<&acheflow_media_api::access::Session>,
        workspace: &str,
        project_id: &acheflow_media_api::server_workspace::ProjectId,
        request: acheflow_media_api::remote_chat::InteractionRequest,
    ) -> Result<bool, String> {
        let queued =
            remote_chat::queue_interaction(self, actor, workspace, project_id, request.clone())?;
        if queued {
            remote_chat::record_interaction_request(self, workspace, project_id, &request);
        }
        Ok(queued)
    }

    pub(crate) fn remote_interaction_executors(
        &self,
        workspace: &str,
        project: &acheflow_media_api::server_workspace::ProjectId,
    ) -> Vec<acheflow_media_api::remote_chat::InteractionExecutor> {
        remote_chat::interaction_directory(self, workspace, project)
    }

    pub(crate) fn workspace_command_routing(&self, workspace: &str) -> bool {
        self.registry.workspace_group(workspace).is_some()
    }

    pub(crate) fn restore_remote_chat(
        &self,
        workspace: &str,
        project: &acheflow_media_api::server_workspace::ProjectId,
        interaction: &mut acheflow_control::interaction::Interaction,
    ) {
        remote_chat::restore(self, workspace, project, interaction);
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut response = (
            StatusCode::from_u16(self.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(serde_json::json!({"error":{"code":"access_denied","message":self.1}})),
        )
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
    }
}
fn denied() -> Error {
    Error(403, "This device does not have permission.")
}
fn now() -> u64 {
    crate::control::now_ms()
}
fn supplied(headers: &HeaderMap) -> Option<&str> {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        return value.to_str().ok()?.strip_prefix("Bearer ");
    }
    let mut matching = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE);
    let (_, token) = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    Some(token)
}
fn origin_allowed(headers: &HeaderMap, trusted: &BTreeSet<String>) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if trusted.contains(origin) {
        return true;
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let authority = &origin[origin.find("://").map(|n| n + 3).unwrap_or(0)..];
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    authority == host && (url.scheme() == "https" || (loopback && url.scheme() == "http"))
}
async fn authorize(
    State(access): State<Arc<Access>>,
    mut request: Request,
    next: Next,
) -> Result<Response, Error> {
    let path = request.uri().path().to_owned();
    if !path.starts_with("/api/") {
        return Ok(next.run(request).await);
    }
    // Never pass a disabled API through to the static file service, or
    // collect a potentially large request body for an unavailable handler.
    if access.host.infrastructure_only
        && request
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .is_none()
    {
        return Err(Error(
            404,
            "This API is unavailable in infrastructure mode.",
        ));
    }
    if !origin_allowed(request.headers(), &access.origins) {
        return Err(Error(403, "This browser origin is not allowed."));
    }
    if request.method() == Method::OPTIONS {
        return Ok(next.run(request).await);
    }
    if request.method() == Method::GET && path == "/api/server/info" {
        return Ok(next.run(request).await);
    }
    let mutation = request.method() != Method::GET && request.method() != Method::HEAD;
    if mutation
        && request
            .headers()
            .get("x-acheflow-request")
            .and_then(|h| h.to_str().ok())
            != Some("1")
    {
        return Err(Error(403, "A same-origin API request is required."));
    }
    if matches!(path.as_str(), browser_login::START | browser_login::POLL)
        && request.method() == Method::POST
    {
        if request.headers().contains_key(header::ORIGIN)
            || request.headers().contains_key(header::COOKIE)
        {
            return Err(denied());
        }
        let mut response = next.run(request).await;
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        return Ok(response);
    }
    if path == "/api/access/pair" && request.method() == Method::POST {
        return Ok(next.run(request).await);
    }
    if matches!(
        (request.method(), path.as_str()),
        (&Method::GET, server_membership::PROTOCOL_PATH)
            | (&Method::POST, "/api/server-membership/join")
            | (&Method::GET, "/api/server-membership/peer-roster")
            | (&Method::POST, server_membership::DISCOVERY_PATH)
            | (&Method::POST, server_membership::DIRECTORY_COMMIT_PATH)
            | (
                &Method::POST,
                server_membership::DIRECTORY_RECOVERY_RECEIPT_PATH
            )
            | (
                &Method::GET,
                server_membership::DIRECTORY_RECOVERY_CERTIFICATE_PATH
            )
            | (&Method::GET, server_membership::DIRECTORY_REPLICA_PATH)
            | (&Method::POST, server_membership::HANDOFF_READY_PATH)
            | (&Method::POST, server_membership::HANDOFF_CHALLENGE_PATH)
            | (&Method::POST, anchor_transport::CREDENTIALS)
            | (&Method::POST, anchor_transport::SUBMIT)
            | (&Method::POST, anchor_transport::POLL)
            | (&Method::POST, quorum_relay::PATH)
            | (&Method::POST, quorum_relay::REPLICATION_PATH)
            | (&Method::POST, "/api/server-membership/chat-collector")
            | (
                &Method::GET | &Method::POST,
                "/api/server-membership/chat-feed"
            )
            | (&Method::GET, "/api/server-membership/chat-history")
            | (&Method::GET, project_transfer::EXPORT)
            | (&Method::GET | &Method::POST, project_events::PEER_PATH)
            | (&Method::POST, peer_messages::PATH)
            | (&Method::POST, peer_subscriptions::PATH)
            | (&Method::POST, remote_chat::PATH)
    ) {
        let membership = matches!(
            path.as_str(),
            server_membership::PROTOCOL_PATH
                | "/api/server-membership/join"
                | "/api/server-membership/peer-roster"
                | server_membership::DISCOVERY_PATH
        );
        if membership && !server_membership::compatible(request.headers()) {
            return Err(server_membership::incompatible());
        }
        let _lease = if path.starts_with("/api/server-membership/chat-") {
            Some(
                access
                    .host
                    .runtime
                    .services
                    .enter(acheflow_media_api::server::MODERATION)
                    .await
                    .ok_or(Error(403, "Moderation unavailable."))?,
            )
        } else {
            None
        };
        let mut response = next.run(request).await;
        if membership {
            response.headers_mut().insert(
                server_membership::VERSION_HEADER,
                header::HeaderValue::from_static(server_membership::VERSION),
            );
        }
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        return Ok(response);
    }
    let token = supplied(request.headers())
        .ok_or(Error(401, "Pair this device with the server."))?
        .to_owned();
    let mut principal = Principal(
        access
            .registry
            .authenticate(&token, now())
            .ok_or(Error(401, "Device session is invalid or expired."))?,
    );
    if mutation && path == "/api/extensions/packages/stage" {
        if !principal.allows(P::ExtensionsUpload) {
            return Err(Error(403, "This device cannot upload extension packages."));
        }
        let permit = access
            .package_checks
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error(429, "Another package operation is in progress."))?;
        request.extensions_mut().insert(Arc::new(permit));
    }
    let body = if mutation {
        let (parts, body) = request.into_parts();
        let limit = if path == "/api/extensions/packages/stage" {
            if !principal.allows(P::ExtensionsUpload) {
                return Err(Error(403, "This device cannot upload extension packages."));
            }
            acheflow_client::package::MAX_ARCHIVE_BYTES
        } else {
            1024 * 1024
        };
        let bytes = if path == "/api/extensions/packages/stage" {
            tokio::time::timeout(std::time::Duration::from_secs(30), to_bytes(body, limit))
                .await
                .map_err(|_| Error(408, "Package upload timed out."))?
                .map_err(|_| Error(413, "Request exceeds limit."))?
        } else {
            to_bytes(body, limit)
                .await
                .map_err(|_| Error(413, "Request exceeds limit."))?
        };
        // A slow body must not carry an expired/revoked session into a handler.
        let original_project = principal.0.project_id.clone();
        principal = Principal(
            access
                .registry
                .authenticate(&token, now())
                .ok_or(Error(401, "Device session is invalid or expired."))?,
        );
        if principal.0.project_id != original_project {
            return Err(Error(409, "Project changed during request."));
        }
        request = Request::from_parts(parts, Body::from(bytes.clone()));
        Some(bytes)
    } else {
        None
    };
    let allowed = match (request.method(), path.as_str()) {
        (&Method::POST, "/api/projects") => true,
        (&Method::GET, "/api/extensions/server-providers") => {
            principal.allows(P::ExtensionsConfigure)
        }
        (&Method::GET, path) if path.starts_with("/api/extensions/server-providers/") => {
            principal.server_accounts()
        }
        (&Method::POST, "/api/access/actions/authorize") => {
            principal.any(&[P::ChatSend, P::ChatDelete, P::UserTimeout])
        }
        (&Method::GET, "/api/extensions/packages") => {
            principal.any(&[P::ExtensionsUpload, P::ExtensionsInstall, P::ExtensionsRun])
        }
        (&Method::POST, "/api/extensions/packages/stage") => principal.allows(P::ExtensionsUpload),
        (&Method::POST, "/api/extensions/packages/install" | "/api/extensions/packages/remove") => {
            principal.allows(P::ExtensionsInstall)
        }
        (&Method::POST, "/api/extensions/packages/allow") => principal.allows(P::ExtensionsRun),
        (&Method::GET | &Method::PUT, path) if path.starts_with("/api/access/server-accounts/") => {
            principal.allows(P::ExtensionsConfigure)
        }
        (&Method::POST | &Method::DELETE, path)
            if path.starts_with("/api/access/server-accounts/") =>
        {
            principal.server_accounts()
        }
        (&Method::GET | &Method::POST | &Method::DELETE, path)
            if path.starts_with("/api/access/personal-accounts/") =>
        {
            true
        }
        (&Method::POST, path) if path.starts_with("/api/access/personal-send/") => {
            principal.allows(P::ChatSend)
        }
        (&Method::GET, path)
            if matches!(path, "/api/relay/analytics" | "/api/relay/preview")
                || path.starts_with("/api/relay/preview/") =>
        {
            principal.allows(P::StudioView)
        }
        (&Method::GET | &Method::POST | &Method::DELETE, "/api/relay") => {
            principal.allows(P::RelayManage)
        }
        (&Method::DELETE, path) if path.starts_with("/api/relay/") => {
            principal.allows(P::RelayManage)
        }
        (&Method::GET, "/api/workspace") => principal.any(&[
            P::StudioView,
            P::ChatRead,
            P::InteractiveView,
            P::InteractiveManage,
            P::ScenesManage,
            P::MediaManage,
            P::WorkspaceManage,
            P::RelayManage,
            P::ExtensionsConfigure,
            P::ExtensionsRun,
        ]),
        (&Method::DELETE, "/api/workspace") => principal.workspace_management(),
        (
            &Method::POST,
            "/api/workspace/import" | "/api/live/output/profile" | "/api/live/format/settings",
        ) => principal.workspace_management(),
        (
            &Method::POST,
            "/api/live/mixer" | "/api/live/take" | "/api/live/sources" | "/api/live/scenes",
        ) => principal.workspace_management(),
        (
            &Method::GET,
            "/api/access/session" | "/api/access/contributions" | "/api/access/my-devices",
        )
        | (&Method::POST, "/api/access/logout" | "/api/access/link-invitations")
        | (&Method::PUT, "/api/access/profile") => true,
        (_, path)
            if path.starts_with("/api/access/users/")
                || path == "/api/access/users"
                || path == "/api/access/links"
                || path == "/api/access/roles" =>
        {
            principal.allows(P::AccessManage)
        }
        (&Method::PUT, path) if path.starts_with("/api/access/devices/") => {
            principal.allows(P::AccessManage)
        }
        (&Method::GET, "/api/access/devices")
        | (&Method::POST, "/api/access/invitations" | browser_login::REVIEW) => {
            principal.allows(P::AccessManage)
        }
        (&Method::GET, "/api/server-membership/roster")
        | (&Method::PUT, server_membership::DIRECTORY_VOTERS_PATH)
        | (&Method::PUT, server_membership::DIRECTORY_CHANGE_PATH)
        | (&Method::PUT, server_membership::DIRECTORY_WRITE_SEAL_PATH)
        | (&Method::POST, server_membership::HANDOFF_PATH)
        | (&Method::GET | &Method::POST, anchor_transport::PROBES)
        | (&Method::GET | &Method::POST | &Method::DELETE, "/api/server-membership/connection")
        | (&Method::POST, "/api/server-membership/invitations") => {
            principal.allows(P::AccessManage)
        }
        (&Method::PUT, path) if path.starts_with("/api/server-membership/anchors/") => {
            principal.allows(P::AccessManage)
        }
        (&Method::PUT, path) if path.starts_with(server_membership::DIRECTORY_LEARNERS_PATH) => {
            principal.allows(P::AccessManage)
        }
        (&Method::PUT, path)
            if path.starts_with("/api/server-membership/workspaces/")
                && path.ends_with("/voters") =>
        {
            principal.allows(P::AccessManage)
        }
        (&Method::GET | &Method::PUT, path)
            if path.starts_with("/api/server-membership/workspaces/")
                && path.ends_with("/voter-replacement") =>
        {
            principal.allows(P::AccessManage)
        }
        (&Method::POST, path)
            if path.starts_with("/api/server-membership/workspaces/")
                && path.ends_with("/leadership-transfer") =>
        {
            principal.allows(P::AccessManage)
        }
        (&Method::DELETE | &Method::PUT, path)
            if path.starts_with("/api/server-membership/members/") =>
        {
            principal.allows(P::AccessManage)
        }
        (&Method::DELETE, path) if path.starts_with("/api/access/devices/") => {
            true // Registry enforces ownership or administrative authority.
        }
        (
            &Method::GET | &Method::PUT,
            "/api/server/settings"
            | "/api/server/settings/egress"
            | "/api/server/settings/services",
        ) => principal.allows(P::ServerConfigure),
        (&Method::GET, "/api/server/logs") => principal.allows(P::ServerLogsRead),
        (&Method::GET, "/api/media/capabilities") => principal.any(&[
            P::StudioView,
            P::ScenesManage,
            P::MediaManage,
            P::RelayManage,
        ]),
        (&Method::GET, "/api/live/status" | "/api/live/telemetry") => {
            principal.any(&[P::StudioView, P::ScenesManage, P::MediaManage])
        }
        (
            &Method::GET,
            "/api/media/cameras" | "/api/media/microphones" | "/api/media/audio-applications",
        ) => principal.allows(P::MediaManage),
        (
            &Method::POST,
            "/api/media/capabilities"
            | "/api/live/stop"
            | "/api/live/format/stop"
            | "/api/live/source-preview"
            | "/api/live/output/restart"
            | "/api/live/outputs",
        ) => principal.allows(P::MediaManage),
        (&Method::GET, path) if path.starts_with("/api/live/monitor/") => {
            principal.all(&P::AUDIO_MONITORING)
        }
        (&Method::GET, path)
            if path.starts_with("/api/live/preview/") || path.starts_with("/api/live/source/") =>
        {
            principal.allows(P::StudioView)
        }
        (&Method::GET, "/api/moderation/workspaces") => {
            acheflow_media_api::project_events::ModerationWorkspace::can_discover(
                &principal.0.device.permissions,
            )
        }
        (&Method::GET, "/api/project-events") => {
            principal.any(&[P::InteractiveView, P::InteractiveManage, P::TeamChatRead])
        }
        (&Method::GET, project_events::ARCHIVE_PATH) => {
            principal.any(&[P::InteractiveView, P::InteractiveManage])
        }
        (&Method::GET, "/api/project-team-chat/history") => principal.allows(P::TeamChatRead),
        (&Method::POST, "/api/project-team-chat") => principal.allows(P::TeamChatSend),
        (&Method::GET, "/api/project-chat-history") => principal.allows(P::ChatRead),
        (&Method::POST, jobs::PATH | jobs::HOSTS | jobs::RULES | jobs::RECONCILE) => {
            principal.workspace_management()
        }
        (&Method::POST, routing::PATH | routing::RECEIPT | discovery::PATH) => {
            discovery::allowed(&principal)
        }
        (&Method::POST, anchor_transport::media::PATH) => {
            principal.workspace_management() && principal.all(&[P::StudioView, P::ChatRead])
        }
        (&Method::POST, catalog::PATH | catalog::PREVIEW | catalog::STOP) => {
            principal.workspace_management()
        }
        (
            &Method::GET,
            project_transfer::TRANSFER | project_transfer::COPIES | project_transfer::BINDINGS,
        )
        | (&Method::GET | &Method::PUT, project_transfer::RULES | project_transfer::ASSIGNMENTS)
        | (
            &Method::POST,
            project_transfer::TRANSFER | project_transfer::RESTORE | project_transfer::APPLY,
        ) => project_transfer::allowed(&principal),
        (&Method::GET, "/api/control/state") => principal.any(&[
            P::StudioView,
            P::ChatRead,
            P::ChatSend,
            P::ServerChatSend,
            P::InteractiveView,
            P::InteractiveManage,
            P::ScenesManage,
            P::ExtensionsConfigure,
            P::ExtensionsRun,
        ]),
        (&Method::PUT, "/api/live/config")
        | (&Method::POST, "/api/live/start" | "/api/live/format/start") => {
            principal.workspace_management()
        }
        (&Method::DELETE, "/api/live/config") => principal.all(&P::WORKSPACE_DEACTIVATION),
        (&Method::POST, "/api/control/executor") => principal.allows(P::ExtensionsRun),
        (&Method::POST, "/api/control/commands") => {
            let command: ControlRequest =
                serde_json::from_slice(body.as_deref().unwrap_or_default())
                    .map_err(|_| Error(400, "Invalid control command."))?;
            principal.command(&command.action)
        }
        _ => false,
    };
    if !allowed {
        return Err(denied());
    }
    let _service_lease = if let Some(id) = crate::services::ServicesState::required(&path) {
        Some(access.host.runtime.services.enter(id).await.ok_or(Error(
            403,
            if id == acheflow_media_api::server::LIVE {
                "Live broadcasting is disabled on this server."
            } else {
                "Required service unavailable."
            },
        ))?)
    } else {
        None
    };
    if path.starts_with("/api/live/monitor/") {
        let slot = access
            .monitor_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error(429, "Audio monitoring slots are busy."))?;
        request.extensions_mut().insert(MonitorGrant {
            _slot: Arc::new(slot),
        });
    }
    let grant = DeviceGrant {
        access: access.clone(),
        session: principal.0.clone(),
    };
    request.extensions_mut().insert(grant.clone());
    request.extensions_mut().insert(principal.clone());
    let admin_action = mutation
        && (path.starts_with("/api/server/settings")
            || path.starts_with("/api/extensions/packages/")
            || path.starts_with("/api/access/server-accounts/")
            || path.starts_with("/api/server-membership/")
            || path == browser_login::REVIEW);
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str().to_owned());
    let method = request.method().clone();
    let mut response = next.run(request).await;
    if admin_action
        && response.status().is_success()
        && let Some(route) = route
    {
        access
            .registry
            .record(&principal.0, now(), method.as_str(), &route)?;
    }
    if response.status().is_success() && !mutation {
        if !grant
            .current()
            .is_some_and(|p| p.0.device.permissions == principal.0.device.permissions)
        {
            return Err(denied());
        }
        let required: &'static [P] = if path.starts_with("/api/live/monitor/") {
            &P::AUDIO_MONITORING
        } else if path.starts_with("/api/relay/preview/") || path == "/api/relay/preview" {
            &[P::StudioView]
        } else {
            &[]
        };
        if !required.is_empty() {
            response = response.map(|body| grant.guard(body, required));
        }
    }
    if response.status().is_success()
        && matches!(
            path.as_str(),
            "/api/control/state"
                | "/api/control/commands"
                | "/api/live/status"
                | "/api/live/config"
                | "/api/live/start"
                | "/api/live/format/start"
                | "/api/live/format/stop"
                | "/api/live/stop"
                | "/api/live/output/restart"
                | "/api/live/outputs"
        )
    {
        let (mut parts, body) = response.into_parts();
        let bytes = to_bytes(body, 16 * 1024 * 1024)
            .await
            .map_err(|_| Error(500, "State response exceeds limit."))?;
        let body = if path.starts_with("/api/control/") {
            let state = serde_json::from_slice(&bytes)
                .map_err(|_| Error(500, "Invalid state response."))?;
            Json(principal.snapshot(state)).into_response()
        } else {
            let state =
                serde_json::from_slice(&bytes).map_err(|_| Error(500, "Invalid live response."))?;
            Json(principal.live(state)).into_response()
        }
        .into_body();
        parts.headers.remove(header::CONTENT_LENGTH);
        response = Response::from_parts(parts, body);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
async fn pair(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    peer: Result<ConnectInfo<SocketAddr>, axum::extract::rejection::ExtensionRejection>,
    Json(request): Json<PairRequest>,
) -> Result<Response, Error> {
    let peer = peer
        .ok()
        .map(|p| p.0.ip().to_string())
        .unwrap_or_else(|| "local".into());
    let mut result = access
        .registry
        .pair(&request.code, &request.name, &peer, now())?;
    let cookie = format!(
        "{COOKIE}={}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=2592000",
        result.token.as_deref().unwrap_or_default()
    );
    let client = headers
        .get("x-acheflow-client")
        .and_then(|h| h.to_str().ok());
    if !matches!(client, Some("native" | "bearer")) {
        result.token = None;
    }
    let mut response = Json(result).into_response();
    if client != Some("bearer") {
        response.headers_mut().insert(
            header::SET_COOKIE,
            cookie
                .parse()
                .map_err(|_| Error(500, "Cannot create device session."))?,
        );
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
async fn contributions(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<serde_json::Value>, Error> {
    let catalog = access.host.contributions.lock().unwrap();
    let principal = grant.current().ok_or(Error(403, "Session expired."))?;
    let member = access.registry.project_member(&principal.0, now())?;
    let mut snapshot = catalog.snapshot(&principal.0);
    snapshot["member"] = serde_json::json!(member);
    snapshot["server_id"] = serde_json::json!(principal.0.server_id);
    snapshot["user_id"] = serde_json::json!(principal.0.user.id);
    snapshot["device_id"] = serde_json::json!(principal.0.device.id);
    Ok(Json(snapshot))
}
async fn session(
    Extension(principal): Extension<Principal>,
) -> Json<acheflow_media_api::access::Session> {
    Json(principal.0)
}
async fn directory(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<AccessDirectory>, Error> {
    access.registry.directory(&principal.0, now()).map(Json)
}
async fn list_links(
    State(a): State<Arc<Access>>,
    Extension(p): Extension<Principal>,
) -> Result<Json<Vec<registry::links::Link>>, Error> {
    Ok(Json(a.registry.links(&p.0, now())?))
}
async fn change_link(
    State(a): State<Arc<Access>>,
    Extension(p): Extension<Principal>,
    Json(link): Json<registry::links::Link>,
) -> Result<(), Error> {
    a.registry.link(&p.0, link, now())?;
    Ok(())
}
async fn change_role(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(data): Json<acheflow_media_api::access::RoleChange>,
) -> Result<Json<String>, Error> {
    access
        .registry
        .change_role(&principal.0, data, now())
        .map(Json)
}
async fn create_user(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(data): Json<UserAccess>,
) -> Result<Json<String>, Error> {
    access
        .registry
        .save_user(&principal.0, None, data, now())
        .map(Json)
}
async fn update_user(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(data): Json<UserAccess>,
) -> Result<Json<String>, Error> {
    access
        .registry
        .save_user(&principal.0, Some(id), data, now())
        .map(Json)
}
async fn remove_user(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<()>, Error> {
    for device in access.registry.remove_user(&principal.0, id, now())? {
        withdraw(&access, &device).await;
    }
    Ok(Json(()))
}
async fn set_limits(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(data): Json<DeviceLimits>,
) -> Result<Json<()>, Error> {
    access
        .registry
        .limits(&principal.0, &id, data, now())
        .map(Json)
}
async fn user_invite(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<acheflow_media_api::access::Invitation>, Error> {
    access
        .registry
        .user_invite(&principal.0, id, now())
        .map(Json)
}
async fn invite(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<InviteRequest>,
) -> Result<Json<acheflow_media_api::access::Invitation>, Error> {
    access
        .registry
        .participant_invite(
            &principal.0,
            request.permissions,
            request.participant_name,
            now(),
        )
        .map(Json)
}
async fn link_invite(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<InviteRequest>,
) -> Result<Json<acheflow_media_api::access::Invitation>, Error> {
    access
        .registry
        .link_invite(&principal.0, request.permissions, now())
        .map(Json)
}
async fn profile(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<ProfileRequest>,
) -> Result<Json<acheflow_media_api::access::Session>, Error> {
    access
        .registry
        .profile(&principal.0, &request.name, now())
        .map(Json)
}
async fn my_devices(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Devices>, Error> {
    Ok(Json(Devices {
        participant_names: Default::default(),
        devices: access.registry.my_devices(&principal.0, now())?,
    }))
}
async fn devices(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Devices>, Error> {
    access.registry.devices(&principal.0, now()).map(Json)
}
async fn revoke(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    access.registry.revoke(&principal.0, &id, now())?;
    withdraw(&access, &id).await;
    Ok(StatusCode::NO_CONTENT)
}
async fn logout(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Response, Error> {
    access
        .registry
        .revoke(&principal.0, &principal.0.device.id, now())?;
    withdraw(&access, &principal.0.device.id).await;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        format!("{COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0")
            .parse()
            .unwrap(),
    );
    Ok(response)
}
async fn withdraw(access: &Access, id: &str) {
    let _command = access.host.command_lock.lock().await;
    withdraw_executor(&access.host, id);
}
fn withdraw_executor(host: &crate::control::ControlHost, id: &str) {
    let workspace = host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|w| w.id.clone());
    let Some(workspace) = workspace else {
        return;
    };
    let mut registry = host.client_execution.lock().unwrap();
    let actors = registry.connections(&workspace, now());
    for actor in actors
        .into_iter()
        .filter(|a| a.client_id.starts_with(&format!("studio-{id}-")))
    {
        let _ = registry.unregister(&workspace, &actor.client_id, actor.generation, now());
    }
}
#[cfg(test)]
mod http_tests;
#[cfg(test)]
pub(crate) mod http_tests_moderation;
#[cfg(test)]
mod tests;

impl Access {
    pub(crate) fn checkpoint(
        &self,
        old: Option<&acheflow_media_api::workspace::Workspace>,
        new: Option<&acheflow_media_api::workspace::Workspace>,
    ) -> Result<(), String> {
        self.registry
            .checkpoint(old, new)
            .map_err(|e| e.1.to_string())
    }
}
async fn projects(
    axum::extract::State(access): axum::extract::State<Arc<Access>>,
    axum::Extension(principal): axum::Extension<Principal>,
    axum::Json(action): axum::Json<acheflow_media_api::projects::ProjectAction>,
) -> Result<axum::Json<acheflow_media_api::projects::ProjectResult>, Error> {
    let services = &access.host.runtime.services;
    access
        .registry
        .projects(
            &principal.0,
            now(),
            action,
            &services.project_types(),
            &services.report(),
        )
        .map(axum::Json)
}
