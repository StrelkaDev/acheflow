use super::*;
use acheflow_media_api::discovery::Instance;

impl Manager {
    pub(crate) async fn advertisements(
        &self,
        host: &ControlHost,
        workspace: &str,
        host_id: &str,
        now: u64,
    ) -> Vec<Instance> {
        let running = self.running.lock().await;
        let Some(w) = host.runtime.saved_state().1.filter(|w| w.id == workspace) else {
            return vec![];
        };
        let rules = host.workspace_executor_rules(&w);
        let leases = host
            .client_execution
            .lock()
            .unwrap()
            .connections(workspace, now);
        let states = self.states.lock().unwrap();
        running
            .iter()
            .filter_map(|(id, task)| {
                let entry = states.get(id)?;
                let binding = w.server_integrations.get(id)?;
                if !binding.enabled
                    || task.spec.workspace != workspace
                    || task.spec.project_id != w.project_id
                    || binding != &task.spec.binding
                    || task.cancel.is_cancelled()
                    || task.join.is_finished()
                    || entry.actor != task.actor
                    || entry.state != "running"
                {
                    return None;
                }
                let registration = entry.registration.as_ref()?;
                let lease = leases.iter().find(|l| {
                    l.client_id == task.actor
                        && l.generation == registration.generation
                        && l.expires_at_ms > now
                })?;
                let channel = lease.connections.iter().find(|c| {
                    c.provider == *id
                        && c.account_id == binding.account_id
                        && c.channel_id == binding.channel_id
                        && registration.connections.iter().any(|r| r.id == c.id)
                })?;
                let grants = effective_channel_policy(
                    &w.client_capabilities,
                    rules.grants(),
                    id,
                    &binding.account_id,
                    &binding.channel_id,
                );
                let permitted = |cap| {
                    channel.capabilities.contains(&cap)
                        && grants.as_ref().is_none_or(|g| g.contains(&cap))
                };
                if !permitted(Capability::ChatRead) {
                    return None;
                }
                let operations = task
                    .descriptors
                    .iter()
                    .filter(|d| d.capability.is_none_or(permitted))
                    .cloned()
                    .collect();
                Some(Instance {
                    version: task.version.clone(),
                    route_api: Some(acheflow_media_api::discovery::ROUTE_API.into()),
                    host_id: host_id.into(),
                    instance_id: format!("provider.{id}"),
                    extension_id: id.clone(),
                    generation: channel.id.clone(),
                    expires_at_ms: lease.expires_at_ms,
                    operations,
                })
            })
            .collect()
    }
}
