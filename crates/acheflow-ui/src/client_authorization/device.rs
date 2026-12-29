use super::*;
use acheflow_client::{
    bridge::ExecutorConnection,
    runtime::{Identity, ProviderRuntime},
};
use acheflow_extension_api::client_execution::*;
use acheflow_media_api::control::{ControlAction, ControlRequest};

#[component]
pub(crate) fn DeviceConsent(id: String, journal: std::path::PathBuf) -> Element {
    let mut enabled = use_signal(|| false);
    rsx! {
       p{class:"form-help",{tr("Allow this extension to flash a cue in this window while this panel is open.")}}
       button{class:"local-extension-action",onclick:move |_|enabled.toggle(),
           if enabled(){{tr("Withdraw local consent")}}else{{tr("Allow local cues")}}
       }
       if enabled(){ActiveCue{id,journal}}
    }
}

#[component]
fn ActiveCue(id: String, journal: std::path::PathBuf) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    let catalog = use_context::<Rc<ClientCatalog>>();
    let mut count = use_signal(|| 0u64);
    let mut error = use_signal(String::new);
    let mut ready = use_signal(|| false);
    let mut lit = use_signal(|| false);
    let permissions = use_signal(std::collections::BTreeSet::<String>::new);
    let session = use_context::<crate::server_access::AccessState>();
    use_future(move || {
        let id = id.clone();
        let journal = journal.clone();
        let catalog = catalog.clone();
        async move {
            let run = async {
                let workspace = client.project.peek().clone();
                let server = session
                    .session
                    .peek()
                    .as_ref()
                    .map(|s| s.server_id.clone())
                    .ok_or("Workspace session unavailable")?;
                let installed = &catalog.installed[&id];
                let connection = Connection {
                    id: crate::project::new_token(),
                    provider: id.clone(),
                    account_id: "device".into(),
                    channel_id: "pulse".into(),
                    channel_label: None,
                    player_url: None,
                    stream_id: None,
                    capabilities: [Capability::InteractionTrigger].into(),
                };
                let actor = format!("studio-{}", &crate::project::new_token()[..32]);
                let generation = now();
                let identity = Identity {
                    workspace_id: workspace.id.clone(),
                    client_id: actor.clone(),
                    generation,
                    connection,
                };
                let mut runtime = ProviderRuntime::new(
                    installed.manifest.clone(),
                    &installed.module,
                    identity,
                    Default::default(),
                )?;
                runtime.enable_execution_journal(journal, &server)?;
                let output = runtime.turn(json!({"type":"start"}), now()).await?;
                if !output.iter().any(|e| {
                    e["type"] == "channel"
                        && e["channel"]["id"] == "pulse"
                        && e["channel"]["capabilities"] == json!(["interaction.trigger"])
                }) {
                    return Err("Invalid local cue declaration".to_owned());
                }
                let permit = runtime.allow_local_pulse()?;
                authorize(
                    client,
                    &workspace,
                    &runtime.identity().connection,
                    permissions,
                )
                .await?;
                let mut registration = Registration {
                    actor,
                    endpoint: crate::media::server_url(&workspace, "/api/control/executor")?,
                    workspace: workspace.target(),
                    generation: None,
                };
                let bridge = registration.bridge()?;
                let mut heartbeat = 0;
                loop {
                    if client.project.peek().target() != workspace.target()
                        || client.project.peek().server_url != workspace.server_url
                    {
                        return Ok(());
                    }
                    if now() >= heartbeat {
                        bridge.heartbeat(&runtime).await?;
                        registration.generation = Some(generation);
                        heartbeat = now() + 10000;
                        ready.set(true);
                    }
                    let result = bridge.execute_pending(&mut runtime, now()).await;
                    if permit.observed() != *count.peek() {
                        count.set(permit.observed());
                        lit.set(true);
                        crate::scene_preview::pause(650).await;
                        lit.set(false);
                    }
                    result?;
                    crate::scene_preview::pause(250).await;
                }
            };
            if let Err(message) = run.await {
                error.set(message)
            }
            ready.set(false);
        }
    });
    rsx! {
       if !error().is_empty(){p{role:"alert",class:"field-error",{tr_text(error())}}}
       else if ready(){p{role:"status",class:"panel-note",style:if lit(){"background:#12624e;color:white;"}else{""},{trf("Local cues received: {0}",&[&count().to_string()])}}}
    }
}
pub(super) struct Registration {
    pub(super) endpoint: String,
    pub(super) workspace: acheflow_media_api::server_workspace::ProjectTarget,
    pub(super) actor: String,
    pub(super) generation: Option<u64>,
}
impl Registration {
    pub(super) fn bridge(&self) -> Result<ExecutorConnection, String> {
        ExecutorConnection::studio(
            self.endpoint.clone(),
            self.workspace.clone(),
            self.actor.clone(),
        )
    }
    #[cfg(test)]
    pub(super) async fn withdraw(&mut self) -> Result<(), String> {
        if let Some(generation) = self.generation.take() {
            self.bridge()?.disconnect(generation).await?;
        }
        Ok(())
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(generation) = self.generation.take()
            && let Ok(bridge) = self.bridge()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            // Scope/task cancellation drops provider I/O immediately; revoke server
            // authority independently. A failed unregister expires under the TTL.
            handle.spawn(async move {
                let _ = bridge.disconnect(generation).await;
            });
        }
    }
}

pub(super) async fn authorize(
    client: crate::control_client::ControlClient,
    workspace: &crate::project::Workspace,
    connection: &Connection,
    mut permissions: Signal<std::collections::BTreeSet<String>>,
) -> Result<(), String> {
    let snapshot = crate::control_client::fetch(workspace, None).await?;
    if snapshot.workspace_id.as_deref() != Some(workspace.id.as_str())
        || snapshot.project_id.as_ref() != Some(&workspace.project_id)
    {
        return Err("Apply this workspace to its server to connect live chat.".into());
    }
    let key = serde_json::to_string(&(
        workspace.id.as_str(),
        workspace.server_url.as_str(),
        connection.account_id.as_str(),
        connection.channel_id.as_str(),
    ))
    .map_err(|_| "Invalid permission identity")?;
    let mut grants = snapshot.client_capabilities.clone();
    if !grants.iter().any(|g| {
        g.provider == connection.provider
            && g.account_id == connection.account_id
            && g.channel_id == connection.channel_id
    }) {
        if permissions.peek().contains(&key) {
            return Err("This channel's workspace permissions were revoked. Re-enable the local integration to reconnect.".into());
        }
        // Explicitly starting local collection with its guest-declared functions is the
        // Studio operator's grant. Existing (possibly narrower) policy is preserved.
        grants.push(CapabilityGrant {
            provider: connection.provider.clone(),
            account_id: connection.account_id.clone(),
            channel_id: connection.channel_id.clone(),
            capabilities: connection.capabilities.clone(),
        });
        let request = ControlRequest {
            project_id: workspace.project_id.clone(),
            workspace_id: workspace.id.clone(),
            request_id: format!("{}:{}", now(), crate::project::new_token()),
            expected_revision: snapshot.revision,
            action: ControlAction::SetClientCapabilities { grants },
        };
        let snapshot = crate::control_client::fetch(workspace, Some(request)).await?;
        client.accept(snapshot);
    }
    permissions.write().insert(key);
    Ok(())
}
