use super::*;

impl ControlHost {
    fn targets_active_project(&self, request: &ControlRequest) -> bool {
        self.runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|w| w.id == request.workspace_id && w.project_id == request.project_id)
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
        let host = self.clone();
        let action = request.action.clone();
        self.execute_detached_if_needed(request, None, move || host.permits_entry(&action, None))
            .await
    }
    pub(super) async fn execute_detached_if_needed(
        self: &Arc<Self>,
        request: ControlRequest,
        actor: Option<acheflow_media_api::access::Session>,
        is_live: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<ControlSnapshot, String> {
        if matches!(&request.action, ControlAction::SetExtension { .. }) {
            // Finish the transition and record its result if the caller disconnects
            // while the previous guest is draining after the settings were saved.
            let host = self.clone();
            return tokio::spawn(async move {
                host.execute_while(request, actor.as_ref(), is_live).await
            })
            .await
            .map_err(|_| "unavailable: extension configuration task stopped")?;
        }
        self.execute_while(request, actor.as_ref(), is_live).await
    }
    /// Native receipts must still be live after waiting for command/guest locks.
    pub(crate) async fn execute_while(
        self: &Arc<Self>,
        request: ControlRequest,
        actor: Option<&acheflow_media_api::access::Session>,
        is_live: impl Fn() -> bool + Send + Sync,
    ) -> Result<ControlSnapshot, String> {
        let _command = self.command_lock.lock().await;
        use acheflow_media_api::server::{LIVE, MODERATION};
        let service = match &request.action {
            ControlAction::SetScene { .. } => Some(LIVE),
            ControlAction::SendChat { .. }
            | ControlAction::SendChatAs { .. }
            | ControlAction::CreatePoll { .. }
            | ControlAction::ClosePoll { .. }
            | ControlAction::SetCommand { .. }
            | ControlAction::SetInteraction { .. }
            | ControlAction::TriggerInteraction { .. }
            | ControlAction::TriggerInteractionOn { .. } => Some(MODERATION),
            _ => None,
        };
        if service.is_some_and(|id| !self.runtime.services.ready(id)) {
            return Err("unavailable: required service stopped".into());
        }
        if !is_live() {
            return Err("unavailable: request expired".into());
        }
        if !self.targets_active_project(&request) {
            return Err("conflict: workspace is not active".into());
        }
        self.snapshot(0, 1);
        if !self.reserve(&request)? {
            return Ok(self.snapshot(0, 200));
        }
        let interaction = match &request.action {
            ControlAction::TriggerInteraction { id }
                if acheflow_extension_api::integration::valid_id(id, 256)
                    && !self.access().is_some_and(|access| {
                        access.workspace_command_routing(&request.workspace_id)
                    }) =>
            {
                let event_id = openssl::sha::sha256(request.request_id.as_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                self.record_project_event(
                    &request.workspace_id,
                    &request.project_id,
                    "ui",
                    ProjectEvent::InteractionRequested {
                        event_id: event_id.clone(),
                        interaction_id: id.clone(),
                    },
                );
                Some((event_id, id.clone()))
            }
            _ => None,
        };
        let result = self.apply(&request, actor, &is_live).await;
        self.complete(&request, &result);
        if let Some((event_id, interaction_id)) = interaction {
            self.record_project_event(
                &request.workspace_id,
                &request.project_id,
                "ui",
                ProjectEvent::Interaction {
                    event_id,
                    interaction_id,
                    outcome: if result.is_ok() {
                        InteractionOutcome::Completed
                    } else {
                        InteractionOutcome::Failed
                    },
                },
            );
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
        if !self.targets_active_project(&request) {
            return Err("conflict: workspace changed".into());
        }
        self.snapshot(0, 1);
        if !self.reserve(&request)? {
            return Ok(());
        }
        let result = match self.runtime.control.try_lock() {
            Ok(_control) if !self.targets_active_project(&request) => {
                Err("conflict: project changed".into())
            }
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

    async fn command_guard(
        &self,
        request: &ControlRequest,
        is_live: &(impl Fn() -> bool + Send + Sync),
        conflict: &'static str,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        let guard = self.runtime.control.lock().await;
        if !self.targets_active_project(request) {
            return Err(conflict.into());
        }
        if !is_live() {
            return Err("unavailable: request expired".into());
        }
        if self
            .runtime
            .control_revision
            .load(std::sync::atomic::Ordering::Acquire)
            != request.expected_revision
        {
            return Err(conflict.into());
        }
        Ok(guard)
    }

    async fn set_client_capabilities(
        self: &Arc<Self>,
        owner: &str,
        grants: &[acheflow_extension_api::client_execution::CapabilityGrant],
    ) -> Result<(), String> {
        acheflow_control::client_execution::ExecutionRegistry::default().set_policy(
            owner,
            grants.to_vec(),
            now_ms(),
        )?;
        self.runtime.update_workspace(owner, |workspace| {
            workspace.client_capabilities = grants.to_vec();
            Ok(())
        })?;
        let shared = self
            .runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .and_then(|workspace| {
                self.workspace_executor_rules(workspace)
                    .grants()
                    .map(<[_]>::to_vec)
            });
        self.client_execution.lock().unwrap().set_channel_policies(
            owner,
            grants.to_vec(),
            shared,
            now_ms(),
        )?;
        self.providers.reconcile(self).await;
        Ok(())
    }

    pub(crate) async fn invoke_entry(
        &self,
        owner: &str,
        id: &str,
        instance: &str,
        call: &acheflow_extension_api::registration::Invocation,
    ) -> Result<(), String> {
        if !self.extension_is_live(owner, id, instance) {
            return Err("unavailable: extension instance changed".into());
        }
        let input = {
            let installed = self.installed.read().unwrap();
            let manifest = &installed.get(id).ok_or("not_found: extension")?.manifest;
            let workspace = self.runtime.workspace.read().unwrap();
            let settings = workspace
                .as_ref()
                .filter(|w| w.id == owner)
                .and_then(|w| w.extensions.get(id))
                .filter(|s| s.enabled)
                .ok_or("unavailable: extension disabled")?;
            let entry = manifest.resolve_entry(call, &settings.config)?;
            json!({"type":"entry","entry":entry,"call":call})
        };
        self.guests
            .lock()
            .await
            .get(id)
            .ok_or("unavailable: extension stopped")?
            .forward(owner, instance, input)
    }

    fn extension_event(
        self: &Arc<Self>,
        request: &ControlRequest,
        id: &str,
        action_id: &str,
        value: &str,
        config: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Result<(), String> {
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
        Ok(())
    }

    async fn apply(
        self: &Arc<Self>,
        request: &ControlRequest,
        actor: Option<&acheflow_media_api::access::Session>,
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
                self.set_client_capabilities(&request.workspace_id, grants)
                    .await?;
            }

            ControlAction::InvokeEntry {
                id,
                instance_id,
                call,
            } => {
                self.invoke_entry(&request.workspace_id, id, instance_id, call)
                    .await?;
            }
            ControlAction::ExtensionEvent {
                id,
                action_id,
                value,
                config,
            } => {
                self.extension_event(request, id, action_id, value, config.as_ref())?;
            }
            ControlAction::SetScene { scene_id, spatial } => {
                let _control = self
                    .command_guard(
                        request,
                        is_live,
                        "conflict: state changed while waiting to edit the scene",
                    )
                    .await?;
                self.set_scene(&request.workspace_id, *scene_id, spatial)?;
            }
            ControlAction::CreatePoll { .. }
            | ControlAction::ClosePoll { .. }
            | ControlAction::SendChat { .. }
            | ControlAction::SendChatAs { .. }
            | ControlAction::SetInteraction { .. }
            | ControlAction::TriggerInteractionOn { .. }
            | ControlAction::TriggerInteraction { .. } => {
                let _control = self
                    .command_guard(
                        request,
                        is_live,
                        "conflict: state changed before the command was applied",
                    )
                    .await?;
                crate::integration_host::command(self, request, actor)?;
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
