//! Shared application services for the UI, extensions and MCP adapters.
use crate::live::RuntimeState;
use acheflow_control::{analytics::Analytics, interaction::Interaction};
use acheflow_media_api::control::*;
use acheflow_media_api::project_events::{EventInput, InteractionOutcome, ProjectEvent};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::Mutex as AsyncMutex;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
struct RequestResult {
    id: String,
    hash: [u8; 32],
    at: u64,
    result: Option<Result<(), String>>,
}
#[derive(Default)]
pub struct Services {
    pub source_frames:
        std::collections::BTreeMap<u32, acheflow_extension_api::visual::VisualSourceFrame>,
    pub initialized: bool,
    pub panels: std::collections::BTreeMap<String, acheflow_extension_api::ExtensionPanel>,
    pub owner: Option<String>,
    pub analytics: Analytics,
    pub interaction: Interaction,
    pub extensions: Vec<ExtensionStatus>,
    pub integrations: acheflow_control::integrations::Integrations,
    pub instances: std::collections::BTreeMap<String, String>,
    pub client_providers: std::collections::BTreeSet<String>,
    pub interaction_events: VecDeque<(String, String)>,
    requests: VecDeque<RequestResult>,
    expired_before: u64,
}

pub struct ControlHost {
    pub runtime: RuntimeState,
    pub client_execution: Mutex<acheflow_control::client_execution::ExecutionRegistry>,
    pub services: Arc<Mutex<Services>>,
    pub extension_storage: Mutex<std::collections::BTreeMap<(String, String), Value>>,
    pub extension_owner: Mutex<Option<String>>,
    pub(crate) command_lock: AsyncMutex<()>,
    pub installed:
        std::sync::RwLock<std::collections::BTreeMap<String, crate::extension_registry::Installed>>,
    pub guests: AsyncMutex<std::collections::HashMap<String, crate::extension_host::Running>>,
    pub events: tokio::sync::broadcast::Sender<Value>,
    pub provider_catalog: std::sync::RwLock<acheflow_client::catalog::ClientCatalog>,
    pub(crate) packages: std::sync::Mutex<Option<std::sync::Arc<acheflow_client::package::Store>>>,
    pub providers: crate::providers::Manager,
}
impl ControlHost {
    pub(crate) fn access(&self) -> Option<Arc<crate::access::Access>> {
        self.runtime.access()
    }

    pub(crate) fn workspace_executor_rules(
        &self,
        workspace: &acheflow_media_api::workspace::Workspace,
    ) -> acheflow_media_api::server_workspace::SharedExecutorRules {
        self.access().map_or_else(
            || workspace.executor_rules.clone(),
            |access| access.shared_workspace_rules(workspace),
        )
    }

    pub(crate) fn record_project_event(&self, workspace: &str, source: &str, event: ProjectEvent) {
        let access = self.access();
        if let Some(access) = access {
            access.queue_project_event(workspace, EventInput {
                source: source.into(),
                occurred_at_ms: now_ms(),
                event,
            });
        }
    }

    pub(crate) fn mirror_shared_chat(
        &self,
        workspace_id: &str,
        epoch: &str,
        records: &[acheflow_media_api::server_membership::SharedChatRecord],
    ) -> bool {
        use acheflow_media_api::server_membership::SharedChatEvent;
        if records.is_empty() {
            return true;
        }
        self.snapshot(0, 1);
        let workspace = self.runtime.workspace.read().unwrap();
        if !workspace.as_ref().is_some_and(|workspace| workspace.id == workspace_id) {
            return false;
        }
        let mut services = self.services.lock().unwrap();
        if services.owner.as_deref() != Some(workspace_id) {
            return false;
        }
        for record in records {
            match &record.event {
                SharedChatEvent::Message { message } => {
                    let _ = services.interaction.mirror_message(message, epoch, record.cursor);
                }
                SharedChatEvent::Delete { message_id } => {
                    services.interaction.delete(&record.provider, &record.channel_id, Some(message_id));
                }
                SharedChatEvent::Clear {} => {
                    services.interaction.mirror_clear(&record.provider, &record.channel_id, epoch, record.cursor);
                }
            }
        }
        true
    }

    pub fn new(runtime: RuntimeState) -> Arc<Self> {
        let host = Arc::new(Self {
            provider_catalog: std::sync::RwLock::new(
                acheflow_client::catalog::ClientCatalog::discover_server_at(
                    &crate::extension_registry::root(),
                ),
            ),
            packages: std::sync::Mutex::new(None),
            providers: Default::default(),
            runtime,
            client_execution: Mutex::new(Default::default()),
            services: Arc::new(Mutex::new(Services::default())),
            extension_storage: Mutex::new(Default::default()),
            extension_owner: Mutex::new(None),
            command_lock: AsyncMutex::new(()),
            installed: std::sync::RwLock::new(crate::extension_registry::discover()),
            guests: AsyncMutex::new(std::collections::HashMap::new()),
            events: tokio::sync::broadcast::channel(512).0,
        });
        *host.runtime.visual_services.write().unwrap() = Some(host.services.clone());
        host
    }
    pub fn installed_ids(&self) -> Vec<String> {
        self.installed.read().unwrap().keys().cloned().collect()
    }
    pub fn extension(&self, id: &str) -> Option<crate::extension_registry::Installed> {
        self.installed.read().unwrap().get(id).cloned()
    }
    pub fn provider(&self, id: &str) -> Option<acheflow_client::catalog::Installed> {
        self.provider_catalog
            .read()
            .unwrap()
            .installed
            .get(id)
            .cloned()
    }
    pub(crate) fn package_execution_allowed(&self, id: &str) -> bool {
        self.packages
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|store| store.execution_allowed(id))
    }
    pub(crate) fn replace_package(&self, package: acheflow_client::package::Prepared) {
        let id = package.review().id.clone();
        match package.review().kind {
            acheflow_extension_api::parts::PartKind::Logic => {
                self.provider_catalog.write().unwrap().installed.remove(&id);
                self.installed.write().unwrap().insert(
                    id,
                    crate::extension_registry::Installed {
                        manifest: package.manifest().clone(),
                        module: package.module().to_vec(),
                    },
                );
            }
            acheflow_extension_api::parts::PartKind::Provider => {
                self.installed.write().unwrap().remove(&id);
                self.provider_catalog
                    .write()
                    .unwrap()
                    .installed
                    .insert(id, package.into_installed());
            }
        }
    }
    pub fn snapshot(&self, after: u64, limit: usize) -> ControlSnapshot {
        let workspace = self.runtime.workspace.read().unwrap();
        let owner = workspace.as_ref().map(|w| w.id.clone());
        let mut state = self.services.lock().unwrap();
        if state.owner != owner || !state.initialized {
            if let Some(previous) = &state.owner {
                self.client_execution
                    .lock()
                    .unwrap()
                    .withdraw_workspace(previous, now_ms());
            }
            *state = Services {
                initialized: true,
                owner: owner.clone(),
                extensions: self
                    .installed
                    .read()
                    .unwrap()
                    .values()
                    .map(|e| ExtensionStatus {
                        id: e.manifest.id.clone(),
                        name: e.manifest.name.clone(),
                        state: "stopped".into(),
                        capabilities: e.manifest.capabilities.clone(),
                        settings: e
                            .manifest
                            .settings
                            .iter()
                            .filter(|s| !s.secret)
                            .cloned()
                            .collect(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            if let Some(workspace) = &owner
                && let Some(access) = self.access()
            {
                access.restore_remote_chat(workspace, &mut state.interaction);
            }
        }
        let executors =
            crate::client_bridge::refresh(self, workspace.as_ref(), &mut state, now_ms());
        let mut chat_senders = crate::client_bridge::chat_senders(&executors);
        if let Some(workspace) = &owner
            && let Some(access) = self.access()
        {
            chat_senders.extend(access.remote_chat_senders(workspace));
        }
        ControlSnapshot {
            server_providers: self
                .providers
                .snapshot(&self.provider_catalog.read().unwrap(), workspace.as_ref()),
            workspace_fingerprint: workspace
                .as_ref()
                .and_then(|w| acheflow_media_api::server_workspace::fingerprint(w).ok()),
            source_types: self
                .installed
                .read()
                .unwrap()
                .iter()
                .flat_map(|(id, installed)| {
                    installed
                        .manifest
                        .source_types
                        .iter()
                        .cloned()
                        .map(
                            |source_type| acheflow_extension_api::visual::RegisteredSourceType {
                                extension_id: id.clone(),
                                source_type,
                            },
                        )
                })
                .collect(),
            source_frames: state.source_frames.values().cloned().collect(),
            client_capabilities: workspace
                .as_ref()
                .map(|w| w.client_capabilities.clone())
                .unwrap_or_default(),
            client_executors: executors,
            chat_senders,
            interaction_executors: owner.as_deref().and_then(|workspace| {
                self.access().map(|access| access.remote_interaction_executors(workspace))
            }).unwrap_or_default(),
            workspace_command_routing: owner.as_deref().is_some_and(|workspace| {
                self.access().is_some_and(|access| access.workspace_command_routing(workspace))
            }),
            extension_settings: workspace
                .as_ref()
                .map(|w| w.extensions.clone())
                .unwrap_or_default(),
            panels: state.panels.values().cloned().collect(),
            edit_revision: workspace.as_ref().map(|w| w.edit_revision).unwrap_or(0),
            workspace_id: owner,
            revision: self
                .runtime
                .control_revision
                .load(std::sync::atomic::Ordering::Acquire),
            chat: state.interaction.messages(after, limit),
            audience: state.analytics.snapshot(now_ms()),
            history: state.analytics.history().iter().cloned().collect(),
            polls: state.interaction.polls(now_ms()),
            commands: state.interaction.commands(),
            extensions: state
                .extensions
                .iter()
                .cloned()
                .map(|mut status| {
                    status.instance_id = state.instances.get(&status.id).cloned();
                    status
                })
                .collect(),
            channels: state.integrations.channels(),
            donations: state.integrations.donations(),
            interactions: state.integrations.interactions(),
            scenes: workspace
                .as_ref()
                .map(|w| w.scenes.clone())
                .unwrap_or_default(),
        }
    }
    pub fn owns(&self, id: &str) -> bool {
        self.runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|w| w.id == id)
    }
    pub fn extension_status(&self, owner: &str, status: ExtensionStatus) {
        if !self.owns(owner) {
            return;
        }
        let mut state = self.services.lock().unwrap();
        if state.owner.as_deref() != Some(owner) {
            return;
        }
        if status.state == "stopped" {
            state.panels.remove(&status.id);
        }
        if matches!(status.state.as_str(), "stopped" | "failed") {
            state
                .source_frames
                .retain(|_, frame| frame.extension_id != status.id);
        }
        if let Some(old) = state.extensions.iter_mut().find(|s| s.id == status.id) {
            *old = status;
        } else if state.extensions.len() < 8 {
            state.extensions.push(status);
        }
    }
    pub fn extension_is_live(&self, owner: &str, id: &str, instance: &str) -> bool {
        self.runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|w| w.id == owner && w.extensions.get(id).is_some_and(|s| s.enabled))
            && self
                .services
                .lock()
                .unwrap()
                .instances
                .get(id)
                .is_some_and(|current| current == instance)
    }
    pub fn disconnect_extension(&self, owner: &str, id: &str) {
        let mut state = self.services.lock().unwrap();
        if state.owner.as_deref() == Some(owner) {
            state.instances.remove(id);
            state
                .source_frames
                .retain(|_, frame| frame.extension_id != id);
            state.panels.remove(id);
            state.integrations.disconnect(id);
            state.analytics.disconnect(id);
            state.interaction.disconnect(id);
        }
    }
    pub async fn publish_from(
        &self,
        owner: &str,
        origin: &str,
        instance: &str,
        effect: Value,
        depth: u8,
    ) -> Result<(), String> {
        let _control = if matches!(
            effect["type"].as_str(),
            Some("chat" | "interaction" | "poll" | "source")
        ) || (effect["type"] == "donation" && effect.get("source_revision").is_some()) {
            Some(self.runtime.control.lock().await)
        } else {
            None
        };
        self.publish_inner(owner, origin, instance, effect, depth, false)
    }
    pub(crate) fn publish_inner(
        &self,
        owner: &str,
        origin: &str,
        instance: &str,
        effect: Value,
        depth: u8,
        client_authorized: bool,
    ) -> Result<(), String> {
        if depth > 4 {
            return Err("extension event chain limit reached".into());
        }
        if !self.owns(owner) {
            return Err("workspace changed".into());
        }
        let mut effect = effect;
        if let Some(key) = match effect["type"].as_str() {
            Some("channel") => Some("channel"),
            Some("donation") => Some("donation"),
            _ => None,
        } {
            let object = effect
                .get_mut(key)
                .and_then(Value::as_object_mut)
                .ok_or("invalid normalized event payload")?;
            object.insert("extension_id".into(), json!(origin));
            if client_authorized && key == "channel" {
                object.remove("player_url");
            }
        }
        if !client_authorized {
            crate::integration_host::validate_effect(self, origin, &effect)?;
        }
        let visual_frame = if effect["type"] == "source" {
            if client_authorized {
                return Err("visual sources require server logic".into());
            }
            let mut frame: acheflow_extension_api::visual::VisualSourceFrame =
                serde_json::from_value(effect["frame"].clone())
                    .map_err(|_| "invalid visual source frame")?;
            frame.extension_id = origin.into();
            frame.document.validate()?;
            acheflow_media_api::appearance::validate_css(&frame.document.css)?;
            let declared = self.extension(origin).is_some_and(|installed| {
                installed
                    .manifest
                    .source_types
                    .iter()
                    .any(|s| s.id == frame.type_id)
            });
            let workspace = self.runtime.workspace.read().unwrap();
            let allowed=workspace.as_ref().is_some_and(|w|w.id==owner&&w.extensions.get(origin).is_some_and(|s|s.enabled)&&w.sources.iter().any(|s|s.id==frame.source_id&&matches!(&s.kind,acheflow_media_api::visual::SourceKind::Extension(config) if config.extension_id==origin&&config.type_id==frame.type_id)));
            if !declared || !allowed {
                return Err("undeclared or inactive visual source".into());
            }
            Some(frame)
        } else {
            None
        };
        let mut state = self.services.lock().unwrap();
        if state.owner.as_deref() != Some(owner)
            || (!client_authorized
                && state
                    .instances
                    .get(origin)
                    .is_none_or(|current| current != instance))
        {
            return Err("extension instance is no longer active".into());
        }
        match effect["type"].as_str() {
            Some("source") => {
                let frame = visual_frame.expect("validated visual frame");
                state.source_frames.insert(frame.source_id, frame);
            }
            Some("audience") => {
                let sample: acheflow_extension_api::audience::AudienceSample =
                    serde_json::from_value(effect["sample"].clone())
                        .map_err(|_| "invalid audience effect")?;
                if sample.platform != origin {
                    return Err(
                        "forbidden: extension cannot publish another platform's audience".into(),
                    );
                }
                state.analytics.record(sample)?;
                state.analytics.capture(now_ms());
            }
            Some("chat") => {
                let message: acheflow_extension_api::interaction::ChatMessage =
                    serde_json::from_value(effect["message"].clone())
                        .map_err(|_| "invalid chat effect")?;
                if message.platform != origin {
                    return Err(
                        "forbidden: extension cannot publish another platform's chat".into(),
                    );
                }
                let before = state.interaction.cursor();
                let action = state.interaction.ingest(message, now_ms())?;
                if state.interaction.cursor() == before {
                    return Ok(());
                }
                drop(state);
                if let Some(action) = action {
                    self.apply_rotation(
                        owner,
                        &acheflow_extension_api::integration::SceneAction {
                            scene_id: action.scene_id,
                            object_id: action.object_id,
                            rotation: action.rotation,
                        },
                    )?;
                }
            }
            Some("delete") => {
                let platform = effect["platform"].as_str().ok_or("missing platform")?;
                let channel = effect["channel_id"].as_str().ok_or("missing channel")?;
                if platform != origin {
                    return Err("forbidden: extension cannot delete another platform's chat".into());
                }
                let message_id = if effect["all"] == true {
                    None
                } else {
                    Some(
                        effect["message_id"]
                            .as_str()
                            .ok_or("missing message identity for deletion")?,
                    )
                };
                state.interaction.delete(platform, channel, message_id);
            }
            Some("panel") => {
                let panel = if effect["panel"].is_object() {
                    serde_json::from_value::<acheflow_extension_api::ExtensionPanel>(
                        effect["panel"].clone(),
                    )
                    .map_err(|_| "invalid extension panel")?
                } else {
                    acheflow_extension_api::ExtensionPanel {
                        extension_id: origin.into(),
                        title: self
                            .extension(origin)
                            .map(|e| e.manifest.name.clone())
                            .unwrap_or_else(|| origin.into()),
                        widgets: vec![acheflow_extension_api::PanelWidget::Label {
                            text: effect["text"].as_str().unwrap_or_default().into(),
                        }],
                    }
                };
                if panel.extension_id != origin
                    || panel.title.len() > 200
                    || panel.widgets.len() > 64
                    || serde_json::to_vec(&panel)
                        .map_err(|_| "invalid panel")?
                        .len()
                        > 65536
                {
                    return Err("invalid extension panel size or identity".into());
                }
                state.panels.insert(origin.into(), panel);
            }
            Some("failure") => {
                return Err(effect["message"]
                    .as_str()
                    .unwrap_or("extension failed")
                    .chars()
                    .take(500)
                    .collect());
            }
            Some("status") => {
                let status = effect["state"].as_str().ok_or("invalid extension state")?;
                if !matches!(
                    status,
                    "running" | "connecting" | "reconnecting" | "needs_authorization" | "failed"
                ) {
                    return Err("invalid extension state".into());
                }
                if matches!(status, "needs_authorization" | "failed") {
                    state.integrations.disconnect(origin);
                    state.analytics.disconnect(origin);
                    state.interaction.disconnect(origin);
                }
                if let Some(entry) = state.extensions.iter_mut().find(|e| e.id == origin) {
                    entry.state = status.into();
                    entry.error = effect["error"]
                        .as_str()
                        .map(|s| s.chars().take(500).collect());
                    entry.account = effect["account"]
                        .as_str()
                        .map(|s| s.chars().take(128).collect());
                }
            }
            Some("poll") => {
                let update = serde_json::from_value(effect["update"].clone())
                    .map_err(|_| "invalid poll update")?;
                let event = crate::integration_host::poll_history(&mut state, origin, update, now_ms())?;
                drop(state);
                if let Some(event) = event {
                    self.record_project_event(owner, origin, event);
                }
            }
            Some("donation") if effect.get("source_revision").is_some() => {
                if client_authorized {
                    return Err("forbidden: donation corrections require server logic".into());
                }
                let source_revision = effect["source_revision"].as_u64().filter(|revision| *revision > 0)
                    .ok_or("invalid_argument: donation source revision")?;
                let donation = serde_json::from_value(effect["donation"].clone())
                    .map_err(|_| "invalid donation")?;
                drop(state);
                return self.access().ok_or("unavailable: project event journal")?
                    .stage_project_event(owner, EventInput {
                        source: origin.into(),
                        occurred_at_ms: now_ms(),
                        event: ProjectEvent::DonationCorrection { donation, source_revision },
                    });
            }
            Some("channel" | "donation" | "interaction" | "delivery") => {
                let (action, changed) =
                    crate::integration_host::publish(&mut state, origin, &effect)?;
                drop(state);
                if effect["type"] == "donation" {
                    let donation = serde_json::from_value(effect["donation"].clone())
                        .map_err(|_| "invalid donation")?;
                    self.record_project_event(owner, origin, ProjectEvent::Donation { donation });
                }
                if !changed {
                    return Ok(());
                }
                let interaction = if effect["type"] == "interaction" && effect["action"] == "trigger" {
                    effect["id"].as_str().zip(effect["event_id"].as_str()).map(
                        |(local_id, event_id)| (event_id.to_owned(), format!("{origin}:{local_id}")),
                    )
                } else {
                    None
                };
                if let Some((event_id, interaction_id)) = &interaction {
                    self.record_project_event(owner, origin, ProjectEvent::InteractionRequested {
                        event_id: event_id.clone(),
                        interaction_id: interaction_id.clone(),
                    });
                }
                let result = action.as_ref().map_or(Ok(()), |action| self.apply_rotation(owner, action));
                if let Some((event_id, interaction_id)) = interaction {
                    self.record_project_event(owner, origin, ProjectEvent::Interaction {
                        event_id,
                        interaction_id,
                        outcome: if result.is_ok() { InteractionOutcome::Completed } else { InteractionOutcome::Failed },
                    });
                }
                result?;
            }
            _ => return Err("unsupported host effect".into()),
        }
        if effect["type"] == "interaction" {
            if effect["action"] == "register" {
                if let Some(id) = effect["interaction"]["id"].as_str() {
                    let id = format!("{origin}:{id}");
                    let state = self.services.lock().unwrap();
                    if let Some(definition) = state
                        .integrations
                        .interactions()
                        .into_iter()
                        .find(|i| i.id == id)
                    {
                        effect["interaction"] = serde_json::to_value(definition)
                            .map_err(|_| "invalid interaction event")?;
                    }
                }
            } else if let Some(id) = effect["id"].as_str() {
                effect["id"] = json!(format!("{origin}:{id}"));
            }
        }
        let _=self.events.send(json!({"type":"event","workspace_id":owner,"name":crate::integration_host::topic(&effect),"origin":origin,"depth":depth,"event":effect,"now_ms":now_ms(),"request_id":format!("{}:{}",now_ms(),acheflow_media_api::workspace::new_token())}));
        Ok(())
    }
    /// Reserve each intent before any asynchronous side effect. Repeated ids never
    /// resend to a provider, including when the prior result is unknown.
    fn reserve(&self, request: &ControlRequest) -> Result<bool, String> {
        let now = now_ms();
        let at = request
            .request_id
            .split_once(':')
            .and_then(|(t, _)| t.parse::<u64>().ok())
            .ok_or("invalid_argument: request_id must be timestamp:unique_id")?;
        if request.request_id.len() > 160
            || at > now.saturating_add(10000)
            || now.saturating_sub(at) > 600000
        {
            return Err("conflict: expired request id".into());
        }
        let bytes = serde_json::to_vec(request).map_err(|_| "invalid_argument")?;
        if bytes.len() > 1024 * 1024 {
            return Err("invalid_argument: command exceeds 1 MiB".into());
        }
        let hash = openssl::sha::sha256(&bytes);
        let mut state = self.services.lock().unwrap();
        if let Some(old) = state.requests.iter().find(|r| r.id == request.request_id) {
            if old.hash != hash {
                return Err("conflict: request id reused with different arguments".into());
            }
            return old
                .result
                .clone()
                .ok_or("conflict: request is still in progress")?
                .map(|()| false);
        }
        if at <= state.expired_before {
            return Err("conflict: request result expired; submit a new intent".into());
        }
        if self
            .runtime
            .control_revision
            .load(std::sync::atomic::Ordering::Acquire)
            != request.expected_revision
        {
            return Err("conflict: state revision changed; refresh before editing".into());
        }
        if state.requests.len() >= 1024 {
            let index = state
                .requests
                .iter()
                .position(|r| r.result.is_some())
                .ok_or("unavailable: command queue is full")?;
            let old = state.requests.remove(index).unwrap();
            state.expired_before = state.expired_before.max(old.at);
        }
        state.requests.push_back(RequestResult {
            id: request.request_id.clone(),
            hash,
            at,
            result: None,
        });
        Ok(true)
    }
    pub async fn execute(
        self: &Arc<Self>,
        request: ControlRequest,
    ) -> Result<ControlSnapshot, String> {
        self.execute_detached_if_needed(request, || true).await
    }
    async fn execute_detached_if_needed(
        self: &Arc<Self>,
        request: ControlRequest,
        is_live: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<ControlSnapshot, String> {
        if matches!(&request.action, ControlAction::SetExtension { .. }) {
            // Finish the transition and record its result if the caller disconnects
            // while the previous guest is draining after the settings were saved.
            let host = self.clone();
            return tokio::spawn(async move { host.execute_while(request, is_live).await })
                .await
                .map_err(|_| "unavailable: extension configuration task stopped")?;
        }
        self.execute_while(request, is_live).await
    }
    /// Native receipts must still be live after waiting for command/guest locks.
    pub(crate) async fn execute_while(
        self: &Arc<Self>,
        request: ControlRequest,
        is_live: impl Fn() -> bool + Send + Sync,
    ) -> Result<ControlSnapshot, String> {
        let _command = self.command_lock.lock().await;
        if !is_live() {
            return Err("unavailable: request expired".into());
        }
        if !self.owns(&request.workspace_id) {
            return Err("conflict: workspace is not active".into());
        }
        self.snapshot(0, 1);
        if !self.reserve(&request)? {
            return Ok(self.snapshot(0, 200));
        }
        let interaction = match &request.action {
            ControlAction::TriggerInteraction { id }
                if acheflow_extension_api::integration::valid_id(id, 256)
                    && !self.access().is_some_and(|access| access.workspace_command_routing(&request.workspace_id)) =>
            {
                let event_id = openssl::sha::sha256(request.request_id.as_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                self.record_project_event(&request.workspace_id, "ui", ProjectEvent::InteractionRequested {
                    event_id: event_id.clone(),
                    interaction_id: id.clone(),
                });
                Some((event_id, id.clone()))
            }
            _ => None,
        };
        let result = self.apply(&request, &is_live).await;
        self.complete(&request, &result);
        if let Some((event_id, interaction_id)) = interaction {
            self.record_project_event(&request.workspace_id, "ui", ProjectEvent::Interaction {
                event_id,
                interaction_id,
                outcome: if result.is_ok() { InteractionOutcome::Completed } else { InteractionOutcome::Failed },
            });
        }
        result?;
        Ok(self.snapshot(0, 200))
    }
    fn complete(&self, request: &ControlRequest, result: &Result<(), String>) {
        let mut state = self.services.lock().unwrap();
        if state.owner.as_deref() == Some(&request.workspace_id) {
            if result.is_ok()
                && !matches!(
                    request.action,
                    ControlAction::SetScene { .. }
                        | ControlAction::SetExtension { .. }
                        | ControlAction::SetClientCapabilities { .. }
                        | ControlAction::SetCallbackProxy { .. }
                        | ControlAction::ExtensionEvent {
                            config: Some(_),
                            ..
                        }
                )
            {
                self.runtime
                    .control_revision
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            }
            if let Some(entry) = state
                .requests
                .iter_mut()
                .find(|r| r.id == request.request_id)
            {
                entry.result = Some(result.clone());
            }
        }
    }
    pub fn apply_extension_scene(&self, request: ControlRequest) -> Result<(), String> {
        let _command = self
            .command_lock
            .try_lock()
            .map_err(|_| "conflict: application command in progress")?;
        if !self.owns(&request.workspace_id) {
            return Err("conflict: workspace changed".into());
        }
        self.snapshot(0, 1);
        if !self.reserve(&request)? {
            return Ok(());
        }
        let result = match self.runtime.control.try_lock() {
            Ok(_control) => match &request.action {
                ControlAction::SetScene { scene_id, spatial } => {
                    self.set_scene(&request.workspace_id, *scene_id, spatial)
                }
                _ => Err("forbidden: unsupported extension action".into()),
            },
            Err(_) => Err("conflict: media configuration in progress".into()),
        };
        self.complete(&request, &result);
        result
    }
    fn set_scene(
        &self,
        owner: &str,
        id: u32,
        spatial: &acheflow_media_api::spatial::SpatialScene,
    ) -> Result<(), String> {
        self.runtime.update_workspace(owner, |workspace| {
            spatial.validate(&workspace.sources.iter().map(|s| s.id).collect::<Vec<_>>())?;
            let scene = workspace
                .scenes
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or("not_found: scene")?;
            scene.spatial = Some(spatial.clone());
            Ok(())
        })
    }

    async fn apply(
        self: &Arc<Self>,
        request: &ControlRequest,
        is_live: &(impl Fn() -> bool + Send + Sync),
    ) -> Result<(), String> {
        match &request.action {
            ControlAction::ForwardExtension { url, instance_id } => {
                crate::extension_forwarding::deliver(
                    self,
                    &request.workspace_id,
                    instance_id,
                    url,
                    &request.request_id,
                    is_live,
                )
                .await?;
            }
            ControlAction::SetCallbackProxy { url } => {
                let address = acheflow_media_api::workspace::normalize_callback_proxy_url(url)?;
                self.runtime
                    .update_workspace(&request.workspace_id, |workspace| {
                        workspace.callback_proxy_url = address;
                        Ok(())
                    })?;
            }
            ControlAction::SetClientCapabilities { grants } => {
                acheflow_control::client_execution::ExecutionRegistry::default().set_policy(
                    &request.workspace_id,
                    grants.clone(),
                    now_ms(),
                )?;
                self.runtime
                    .update_workspace(&request.workspace_id, |workspace| {
                        workspace.client_capabilities = grants.clone();
                        Ok(())
                    })?;
                let shared = self.runtime.workspace.read().unwrap().as_ref()
                    .and_then(|workspace| self.workspace_executor_rules(workspace).grants().map(<[_]>::to_vec));
                self.client_execution.lock().unwrap().set_channel_policies(
                    &request.workspace_id,
                    grants.clone(),
                    shared,
                    now_ms(),
                )?;
                self.providers.reconcile(self).await;
            }

            ControlAction::ExtensionEvent {
                id,
                action_id,
                value,
                config,
            } => {
                if action_id.is_empty() || action_id.len() > 128 || value.len() > 8192 {
                    return Err("invalid_argument: extension action".into());
                }
                if !self.services.lock().unwrap().instances.contains_key(id) {
                    return Err("unavailable: extension is not running".into());
                }
                if let Some(config) = config {
                    crate::workspace_extensions::configure_extension(
                        self,
                        &request.workspace_id,
                        id,
                        config,
                    )?;
                }
                let _=self.events.send(json!({"type":"action","workspace_id":request.workspace_id,"origin":"ui","target":id,"action_id":action_id,"value":value,"depth":0,"now_ms":now_ms(),"request_id":request.request_id}));
            }
            ControlAction::SetScene { scene_id, spatial } => {
                let _control = self.runtime.control.lock().await;
                if !is_live() {
                    return Err("unavailable: request expired".into());
                }
                if self
                    .runtime
                    .control_revision
                    .load(std::sync::atomic::Ordering::Acquire)
                    != request.expected_revision
                {
                    return Err("conflict: state changed while waiting to edit the scene".into());
                }
                self.set_scene(&request.workspace_id, *scene_id, spatial)?;
            }
            ControlAction::CreatePoll { .. }
            | ControlAction::ClosePoll { .. }
            | ControlAction::SendChat { .. }
            | ControlAction::SendChatAs { .. }
            | ControlAction::SetInteraction { .. }
            | ControlAction::TriggerInteractionOn { .. }
            | ControlAction::TriggerInteraction { .. } => {
                let _control = self.runtime.control.lock().await;
                if !is_live() {
                    return Err("unavailable: request expired".into());
                }
                if self
                    .runtime
                    .control_revision
                    .load(std::sync::atomic::Ordering::Acquire)
                    != request.expected_revision
                {
                    return Err("conflict: state changed before the command was applied".into());
                }
                crate::integration_host::command(self, request)?;
            }
            ControlAction::SetCommand { command } => self
                .services
                .lock()
                .unwrap()
                .interaction
                .set_command(command.clone())?,
            ControlAction::SetExtension {
                id,
                enabled,
                config,
            } => {
                crate::workspace_extensions::set_extension(
                    self,
                    &request.workspace_id,
                    id,
                    *enabled,
                    config.as_ref(),
                )
                .await?;
            }
        }
        Ok(())
    }
    pub(crate) fn apply_rotation(
        &self,
        owner: &str,
        action: &acheflow_extension_api::integration::SceneAction,
    ) -> Result<(), String> {
        if action.rotation.iter().any(|v| !v.is_finite()) {
            return Err("invalid interaction rotation".into());
        }
        self.runtime.update_workspace(owner, |workspace| {
            let object = workspace
                .scenes
                .iter_mut()
                .find(|s| s.id == action.scene_id)
                .and_then(|s| s.spatial.as_mut())
                .and_then(|s| s.objects.iter_mut().find(|o| o.id == action.object_id))
                .ok_or("interaction object not found")?;
            object.transform.rotation = action.rotation;
            Ok(())
        })
    }
}

#[derive(Deserialize, Default)]
pub struct SnapshotQuery {
    pub after: Option<u64>,
    pub limit: Option<usize>,
}
pub async fn snapshot(
    State(host): State<Arc<ControlHost>>,
    Query(query): Query<SnapshotQuery>,
) -> Json<ControlSnapshot> {
    Json(host.snapshot(query.after.unwrap_or(0), query.limit.unwrap_or(200)))
}
pub async fn command(
    State(host): State<Arc<ControlHost>>,
    axum::Extension(grant): axum::Extension<crate::access::DeviceGrant>,
    Json(request): Json<ControlRequest>,
) -> Result<Json<ControlSnapshot>, (StatusCode, Json<Value>)> {
    let action = request.action.clone();
    let authorized = move || grant.current().is_some_and(|actor| actor.command(&action));
    host.execute_detached_if_needed(request, authorized.clone()).await.map(Json).map_err(|message|{
        let status=if !authorized() {StatusCode::FORBIDDEN} else if message.starts_with("conflict") {StatusCode::CONFLICT}else {StatusCode::BAD_REQUEST};
        (status,Json(json!({"error":{"code":message.split(':').next().unwrap_or("invalid_argument"),"message":message}})))
    })
}

impl Services {
    pub(crate) fn visual_documents(
        &self,
        workspace: &acheflow_media_api::workspace::Workspace,
        now: u64,
    ) -> std::collections::HashMap<u32, acheflow_media_api::visual::SourceDocument> {
        let state = self;
        if state.owner.as_deref() != Some(workspace.id.as_str()) {
            return Default::default();
        }
        let frames = state
            .source_frames
            .values()
            .filter(|frame| {
                workspace
                    .extensions
                    .get(&frame.extension_id)
                    .is_some_and(|config| config.enabled)
                    && state.instances.contains_key(&frame.extension_id)
            })
            .cloned()
            .collect::<Vec<_>>();
        acheflow_media_api::visual::source_documents(
            &workspace.sources,
            &state.interaction.messages(0, 200).entries,
            &frames,
            now,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use acheflow_media_api::{
        spatial::SpatialScene,
        workspace::{Orientation, Workspace},
    };
    #[test]
    fn client_executor_metadata_is_workspace_scoped_and_switching_withdraws_authority() {
        use acheflow_extension_api::client_execution::*;
        let (host, workspace) = host();
        {
            let mut saved = host.runtime.workspace.write().unwrap();
            let saved = saved.as_mut().unwrap();
            saved
                .extensions
                .entry("fixture".into())
                .or_default()
                .enabled = true;
            saved.client_capabilities = vec![CapabilityGrant {
                provider: "fixture".into(),
                account_id: "bot".into(),
                channel_id: "channel".into(),
                capabilities: std::collections::BTreeSet::from([Capability::ChatRead]),
            }];
        }
        let now = now_ms();
        {
            let mut registry = host.client_execution.lock().unwrap();
            registry
                .set_policy(
                    &workspace.id,
                    vec![CapabilityGrant {
                        provider: "fixture".into(),
                        account_id: "bot".into(),
                        channel_id: "channel".into(),
                        capabilities: std::collections::BTreeSet::from([Capability::ChatRead]),
                    }],
                    now,
                )
                .unwrap();
            registry
                .register(
                    &workspace.id,
                    "authenticated-client",
                    ClientRegistration {
                        version: CLIENT_EXECUTION_VERSION,
                        generation: 1,
                        connections: vec![Connection {
                            channel_label: None,
                            player_url: None,
                            stream_id: None,
                            id: "connection".into(),
                            provider: "fixture".into(),
                            account_id: "bot".into(),
                            channel_id: "channel".into(),
                            capabilities: std::collections::BTreeSet::from([Capability::ChatRead]),
                        }],
                    },
                    now,
                )
                .unwrap();
        }
        let snapshot = host.snapshot(0, 1);
        assert_eq!(snapshot.client_executors.len(), 1);
        assert_eq!(
            snapshot.client_executors[0].client_id,
            "authenticated-client"
        );
        *host.runtime.workspace.write().unwrap() = Some(Workspace::default());
        assert!(host.snapshot(0, 1).client_executors.is_empty());
        assert!(
            host.client_execution
                .lock()
                .unwrap()
                .connections(&workspace.id, now + 1)
                .is_empty()
        );
    }
    #[tokio::test]
    async fn client_side_extensions_cannot_be_activated_by_the_server_host() {
        let (mut host, workspace) = host();
        let manifest = &mut Arc::get_mut(&mut host)
            .unwrap()
            .installed
            .get_mut()
            .unwrap()
            .get_mut("sample")
            .unwrap()
            .manifest;
        manifest.source_types.clear();
        manifest
            .capabilities
            .retain(|capability| capability != "source");
        manifest.execution_side = acheflow_extension_api::integration::ExecutionSide::Client;
        let result =
            crate::extension_host::set_enabled(host.clone(), &workspace.id, "sample", true).await;
        assert!(
            result
                .unwrap_err()
                .contains("cannot be installed or activated")
        );
        assert!(host.snapshot(0, 1).panels.is_empty());
        assert!(host.guests.lock().await.is_empty());
        assert!(host.services.lock().unwrap().instances.is_empty());
    }
    pub fn host() -> (Arc<ControlHost>, Workspace) {
        let runtime = crate::live::Runtime::new(
            Arc::new(AsyncMutex::new(Default::default())),
            "127.0.0.1:1935".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_scene(Orientation::Horizontal);
        *runtime.workspace.write().unwrap() = Some(workspace.clone());
        runtime
            .activated
            .store(true, std::sync::atomic::Ordering::Release);
        let mut host = ControlHost::new(runtime);
        Arc::get_mut(&mut host).unwrap().installed =
            std::sync::RwLock::new(crate::extension_registry::discover_at(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions"),
            ));
        host.snapshot(0, 1);
        (host, workspace)
    }
    #[tokio::test]
    async fn loaded_guest_panel_actions_and_stop_complete_through_host_services() {
        let (host, workspace) = host();
        let request = |action, revision, suffix| ControlRequest {
            workspace_id: workspace.id.clone(),
            request_id: format!("{}:{suffix}", now_ms()),
            expected_revision: revision,
            action,
        };
        host.execute(request(
            ControlAction::SetExtension {
                id: "sample".into(),
                enabled: true,
                config: None,
            },
            0,
            "enable",
        ))
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !host.snapshot(0, 1).panels.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        host.execute(request(
            ControlAction::ExtensionEvent {
                id: "sample".into(),
                action_id: "increment".into(),
                value: String::new(),
                config: None,
            },
            1,
            "action",
        ))
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let panels = host.snapshot(0, 1).panels;
                if serde_json::to_value(&panels)
                    .unwrap()
                    .to_string()
                    .contains("\"value\":\"1\"")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let state = host
            .execute(request(
                ControlAction::SetExtension {
                    id: "sample".into(),
                    enabled: false,
                    config: None,
                },
                2,
                "stop",
            ))
            .await
            .unwrap();
        assert_eq!(
            state
                .extensions
                .iter()
                .find(|s| s.id == "sample")
                .unwrap()
                .state,
            "stopped"
        );
        assert!(host.guests.lock().await.is_empty());
        assert!(
            state.panels.is_empty(),
            "disabled extensions must remove their panels"
        );
    }
    #[tokio::test]
    async fn repeated_scene_intents_do_not_repeat_or_allow_changed_payloads() {
        let (host, workspace) = host();
        let mut request = ControlRequest {
            workspace_id: workspace.id,
            request_id: format!("{}:test", now_ms()),
            expected_revision: 0,
            action: ControlAction::SetScene {
                scene_id: 1,
                spatial: SpatialScene::from_canvas(&workspace.horizontal.base),
            },
        };
        assert_eq!(host.execute(request.clone()).await.unwrap().revision, 1);
        assert_eq!(host.execute(request.clone()).await.unwrap().revision, 1);
        request.expected_revision = 1;
        assert!(host.execute(request).await.unwrap_err().contains("reused"));
    }
    #[tokio::test]
    async fn stale_workspace_apply_cannot_erase_a_remote_scene_edit() {
        let (host, workspace) = host();
        let mut remote = SpatialScene::from_canvas(&workspace.horizontal.base);
        remote.objects[0].transform.rotation[1] = 45.;
        host.execute(ControlRequest {
            workspace_id: workspace.id.clone(),
            request_id: format!("{}:remote", now_ms()),
            expected_revision: 0,
            action: ControlAction::SetScene {
                scene_id: 1,
                spatial: remote,
            },
        })
        .await
        .unwrap();
        assert!(
            crate::live::configure(State(host.runtime.clone()), Json(workspace))
                .await
                .is_err()
        );
        let mut current = host.runtime.workspace.read().unwrap().clone().unwrap();
        current.scenes[0].spatial = None;
        assert!(
            crate::live::configure(State(host.runtime.clone()), Json(current))
                .await
                .is_ok()
        );
    }
    #[tokio::test]
    async fn wrong_workspace_stale_edits_and_unavailable_poll_targets_are_explicit() {
        let (host, workspace) = host();
        let mut request = ControlRequest {
            workspace_id: "other".into(),
            request_id: format!("{}:test", now_ms()),
            expected_revision: 0,
            action: ControlAction::SetExtension {
                id: "sample".into(),
                enabled: true,
                config: None,
            },
        };
        assert!(host.execute(request.clone()).await.is_err());
        request.workspace_id = workspace.id;
        request.expected_revision = 10;
        assert!(host.execute(request.clone()).await.is_err());
        request.expected_revision = 0;
        request.action = ControlAction::CreatePoll {
            poll: acheflow_extension_api::interaction::PollRequest {
                question: "Test?".into(),
                options: vec!["A".into(), "B".into()],
                channels: vec!["twitch:123".into()],
                duration_seconds: 10,
            },
        };
        assert!(
            host.execute(request)
                .await
                .unwrap_err()
                .contains("unavailable")
        );
        assert!(host.snapshot(0, 1).polls.is_empty());
    }
}
