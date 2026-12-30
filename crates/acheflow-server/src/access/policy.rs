use acheflow_media_api::{
    access::{Permission as P, Session},
    control::{ControlAction, ControlSnapshot},
    live::LiveStatus,
};

#[derive(Clone)]
pub(crate) struct Principal(pub Session);
impl Principal {
    pub fn allows(&self, permission: P) -> bool {
        self.0.device.permissions.contains(&permission)
    }
    pub fn all(&self, permissions: &[P]) -> bool {
        permissions.iter().all(|p| self.allows(*p))
    }
    pub fn any(&self, permissions: &[P]) -> bool {
        permissions.iter().any(|p| self.allows(*p))
    }
    pub fn server_accounts(&self) -> bool {
        self.all(&[P::ExtensionsConfigure, P::ExtensionsRun])
    }
    pub fn workspace_management(&self) -> bool {
        self.all(&P::WORKSPACE_MANAGEMENT)
    }
    pub fn command(&self, action: &ControlAction) -> bool {
        match action {
            ControlAction::SetCallbackProxy { .. } => self.allows(P::ExtensionsConfigure),
            ControlAction::SendChat { .. } | ControlAction::SendChatAs { .. } => {
                self.allows(P::ServerChatSend)
            }
            ControlAction::SetScene { .. } => self.allows(P::ScenesManage),
            ControlAction::CreatePoll { .. } | ControlAction::ClosePoll { .. } => {
                self.allows(P::InteractiveManage)
            }
            ControlAction::SetCommand { .. }
            | ControlAction::SetInteraction { .. }
            | ControlAction::TriggerInteractionOn { .. }
            | ControlAction::TriggerInteraction { .. } => {
                self.all(&[P::InteractiveManage, P::ScenesManage])
            }
            ControlAction::SetExtension { config, .. } => {
                self.allows(P::ExtensionsRun)
                    && (config.is_none() || self.allows(P::ExtensionsConfigure))
            }
            ControlAction::SetClientCapabilities { .. }
            | ControlAction::ForwardExtension { .. } => {
                self.all(&[P::ExtensionsConfigure, P::ExtensionsRun])
            }
            // A generic guest panel action can run arbitrary declared effects.
            ControlAction::InvokeEntry { .. } | ControlAction::ExtensionEvent { .. } => {
                self.all(&P::EXTENSION_PANEL_ACTION)
            }
        }
    }
    pub fn snapshot(&self, mut snapshot: ControlSnapshot) -> ControlSnapshot {
        if !self.allows(P::ServerChatSend) {
            snapshot.chat_senders.clear();
        }
        if !self.all(&[P::InteractiveManage, P::ScenesManage]) {
            snapshot.interaction_executors.clear();
        }
        if !self.allows(P::ExtensionsConfigure) {
            for provider in &mut snapshot.server_providers {
                provider.account_id = None;
                provider.setting_options.clear();
            }
            snapshot
                .client_executors
                .retain(|executor| !executor.client_id.starts_with("server-"));
            for connection in snapshot
                .client_executors
                .iter_mut()
                .flat_map(|executor| &mut executor.connections)
                .chain(
                    snapshot
                        .interaction_executors
                        .iter_mut()
                        .filter_map(|executor| executor.connection.as_mut()),
                )
            {
                connection.account_id.clear();
            }
        }
        if !self.workspace_management() {
            snapshot.workspace_fingerprint = None;
        }
        if !self.allows(P::ChatRead) {
            snapshot.chat = Default::default();
        }
        if !self.any(&[P::StudioView, P::ScenesManage]) {
            snapshot.scenes.clear();
            snapshot.source_frames.clear();
            snapshot.source_types.clear();
        }
        if !self.any(&[P::InteractiveView, P::InteractiveManage]) {
            snapshot.polls.clear();
            snapshot.commands.clear();
            snapshot.donations.clear();
            snapshot.interactions.clear();
        }
        if !self.allows(P::ExtensionsConfigure) {
            snapshot.extension_settings.clear();
            snapshot.client_capabilities.clear();
            snapshot.panels.clear();
            for extension in &mut snapshot.extensions {
                extension.entry_values.clear();
            }
        }
        if !self.allows(P::ExtensionsRun) {
            snapshot.client_executors.clear();
        }
        if !self.any(&[P::ExtensionsConfigure, P::ExtensionsRun]) {
            snapshot.extensions.clear();
        }
        if !self.any(&[P::StudioView, P::InteractiveView]) {
            snapshot.audience = Default::default();
            snapshot.history.clear();
        }
        for extension in &mut snapshot.extensions {
            extension.error = None;
        }
        snapshot
    }
    pub fn live(&self, mut status: LiveStatus) -> LiveStatus {
        if !self.allows(P::MediaManage) {
            status.server_load.clear();
            for source in &mut status.sources {
                source.error = None;
            }
            for format in &mut status.formats {
                format.error = None;
                for output in &mut format.outputs {
                    output.error = None;
                }
            }
        }
        status
    }
    pub fn executor_id(&self, requested: &str) -> String {
        let digest = super::registry::hash(requested);
        format!("studio-{}-{}", self.0.device.id, &digest[..24])
    }
}
