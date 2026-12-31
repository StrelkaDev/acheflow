//! One generic WASM lifecycle for every installed extension.
use crate::control::{ControlHost, now_ms};
use acheflow_control::extensions::Guest;
use acheflow_media_api::control::{ControlAction, ControlRequest, ExtensionStatus};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub struct Running {
    pub(crate) project: acheflow_media_api::server_workspace::ProjectId,
    pub(crate) links: acheflow_extension_api::dependency::Locks,
    ready: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) version: Option<String>,
    descriptors: Vec<acheflow_extension_api::discovery::Descriptor>,
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<()>,
    owner: String,
    instance: String,
    forward: tokio::sync::mpsc::Sender<Value>,
}
impl Running {
    pub(crate) fn current(&self, host: &ControlHost, owner: &str, id: &str) -> bool {
        self.owner == owner
            && !self.cancel.is_cancelled()
            && !self.join.is_finished()
            && host.extension_is_live(owner, id, &self.instance)
    }
    pub(crate) fn advertisement(
        &self,
        host: &ControlHost,
        workspace: &str,
        id: &str,
    ) -> Option<(String, Vec<acheflow_extension_api::discovery::Descriptor>)> {
        (self.owner == workspace
            && !self.cancel.is_cancelled()
            && !self.join.is_finished()
            && host.extension_is_live(workspace, id, &self.instance))
        .then(|| (self.instance.clone(), self.descriptors.clone()))
    }

    pub(crate) fn forward(&self, owner: &str, instance: &str, input: Value) -> Result<(), String> {
        if self.owner != owner || self.instance != instance || self.cancel.is_cancelled() {
            return Err("unavailable: forwarding instance changed".into());
        }
        self.forward
            .try_send(input)
            .map_err(|_| "unavailable: forwarding inbox is full or stopped".into())
    }
}
pub fn failed(host: &ControlHost, owner: &str, id: &str, error: String) {
    let Some(extension) = host.extension(id) else {
        return;
    };
    {
        let mut state = host.services.lock().unwrap();
        state.integrations.disconnect(id);
        state.analytics.disconnect(id);
        state.interaction.disconnect(id);
    }
    host.extension_status(
        owner,
        ExtensionStatus {
            version: extension.manifest.version.clone(),
            id: id.into(),
            name: extension.manifest.name.clone(),
            state: "failed".into(),
            error: Some(error),
            capabilities: extension.manifest.capabilities.clone(),
            settings: extension
                .manifest
                .settings
                .iter()
                .filter(|s| !s.secret)
                .cloned()
                .collect(),
            ..Default::default()
        },
    );
}
pub async fn set_enabled(
    host: Arc<ControlHost>,
    owner: &str,
    id: &str,
    enabled: bool,
) -> Result<(), String> {
    set_enabled_with_commit(host, owner, id, enabled, |_| Ok(())).await
}

pub(crate) async fn set_enabled_with_commit(
    host: Arc<ControlHost>,
    owner: &str,
    id: &str,
    enabled: bool,
    commit: impl FnOnce(acheflow_extension_api::dependency::Locks) -> Result<(), String> + Send,
) -> Result<(), String> {
    let extension = host.extension(id).ok_or("not_found: extension")?;
    if enabled && !host.package_execution_allowed(id) {
        return Err("forbidden: allow execution of this installed package first".into());
    }
    let manifest = extension.manifest.clone();
    manifest.require_host(acheflow_extension_api::parts::ExecutionHost::Server)?;
    if manifest.execution_side == acheflow_extension_api::integration::ExecutionSide::Client {
        return Err("client integrations cannot be installed or activated on the server".into());
    }
    manifest.validate()?;
    let mut running = host.guests.lock().await;
    let mut links = acheflow_extension_api::dependency::Locks::new();
    let mut warning = None;
    let mut project = Default::default();
    if enabled {
        let w = host.runtime.workspace.read().unwrap();
        let workspace = w
            .as_ref()
            .filter(|w| w.id == owner)
            .ok_or("workspace changed")?;
        project = workspace.project_id.clone();
        let mut plan = crate::dependencies::activation(&host, workspace, id, |key| {
            running.get(key).is_some_and(|r| {
                r.owner == owner
                    && r.project == project
                    && host.services.lock().unwrap().instances.get(key) == Some(&r.instance)
                    && !r.join.is_finished()
                    && !r.cancel.is_cancelled()
                    && r.ready.load(std::sync::atomic::Ordering::Acquire)
            })
        })?;
        links = plan.edges.remove(id).unwrap_or_default();
        host.validate_targets(&manifest, &links)?;
        if !plan.degraded.is_empty() {
            warning = Some(format!(
                "Optional features unavailable: {:?}",
                plan.degraded
            ));
        }
    }
    let guest = enabled
        .then(|| Guest::load_part(&extension.module, &manifest))
        .transpose()?;
    // Keep the old guest and its instance fence until the new settings are durable.
    commit(links.clone())?;
    // Withdraw the closure in reverse topological order, including optional
    // consumers which will be rebound by reconciliation.
    let mut affected = vec![id.to_owned()];
    while let Some(next) = running
        .iter()
        .find(|(key, r)| {
            !affected.contains(key) && r.links.values().any(|b| affected.contains(&b.provider))
        })
        .map(|(key, _)| key.clone())
    {
        affected.push(next);
    }
    while affected.len() > 1 {
        let index = affected
            .iter()
            .position(|key| {
                key != id
                    && !affected.iter().any(|k| {
                        running
                            .get(k)
                            .is_some_and(|r| r.links.values().any(|b| &b.provider == key))
                    })
            })
            .ok_or("cycle in running guests")?;
        let key = affected.remove(index);
        if let Some(old) = running.remove(&key) {
            host.disconnect_extension(&old.owner, &key);
            old.cancel.cancel();
            let _ = old.join.await;
            failed(&host, &old.owner, &key, format!("Dependency {id} stopped"));
        }
    }
    host.disconnect_extension(owner, id);
    if let Some(old) = running.remove(id) {
        old.cancel.cancel();
        let _ = old.join.await;
    }
    let status = ExtensionStatus {
        error: warning,
        entries: manifest.entries.clone(),
        version: manifest.version.clone(),
        id: id.into(),
        name: manifest.name.clone(),
        capabilities: manifest.capabilities.clone(),
        settings: manifest
            .settings
            .iter()
            .filter(|s| !s.secret)
            .cloned()
            .collect(),
        state: if enabled { "running" } else { "stopped" }.into(),
        ..Default::default()
    };
    host.extension_status(owner, status);
    let Some(guest) = guest else {
        return Ok(());
    };
    let guest = Arc::new(Mutex::new(guest));
    let instance = acheflow_media_api::workspace::new_token();
    host.services
        .lock()
        .unwrap()
        .instances
        .insert(id.into(), instance.clone());
    let cancel = host.runtime.shutdown.child_token();
    let task_cancel = cancel.clone();
    let task_host = host.clone();
    let owner = owner.to_owned();
    let id = id.to_owned();
    let version = manifest.version.clone();
    let descriptors = manifest.descriptors.clone();
    let installed_id = manifest.id.clone();
    let instance_id = instance.clone();
    let owner_id = owner.clone();
    let (forward, inbox) = tokio::sync::mpsc::channel(32);
    let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (started, initialized) = tokio::sync::oneshot::channel();
    let generations = links
        .values()
        .map(|b| (b.provider.clone(), running[&b.provider].instance.clone()))
        .collect();
    let context = Dependencies {
        generations,
        project: project.clone(),
        started: Some(started),
        links: links.clone(),
        ready: ready.clone(),
    };
    let join = tokio::spawn(async move {
        let result = tokio::select! {_=task_cancel.cancelled()=>Ok(()),result=run(&task_host,&owner,&id,&instance,guest,&manifest,inbox,context)=>result};
        task_host.withdraw(&id, &instance);
        if let Err(error) = result
            && task_host.extension_is_live(&owner, &id, &instance)
        {
            failed(&task_host, &owner, &id, error);
            task_host.disconnect_extension(&owner, &id);
        }
    });
    running.insert(
        installed_id,
        Running {
            project,
            links,
            ready,
            version,
            descriptors,
            cancel,
            join,
            owner: owner_id,
            instance: instance_id,
            forward,
        },
    );
    drop(running);
    if !extension.manifest.contributions.is_empty()
        || !extension.manifest.dependencies.empty()
        || extension.manifest.version.is_some()
            && host.installed.read().unwrap().values().any(|e| {
                e.manifest
                    .dependencies
                    .requires
                    .values()
                    .any(|r| r.target.package.as_ref() == Some(&extension.manifest.id))
            })
    {
        initialized
            .await
            .map_err(|_| "dependency initialization failed")?;
    }
    Ok(())
}
async fn invoke(guest: &Arc<Mutex<Guest>>, input: Value) -> Result<Vec<Value>, String> {
    let guest = guest.clone();
    tokio::task::spawn_blocking(move || {
        guest
            .lock()
            .map_err(|_| "extension instance failed".to_owned())?
            .call(input)
    })
    .await
    .map_err(|_| "extension worker failed".to_owned())?
}
struct Dependencies {
    project: acheflow_media_api::server_workspace::ProjectId,
    generations: std::collections::BTreeMap<String, String>,
    started: Option<tokio::sync::oneshot::Sender<()>>,
    links: acheflow_extension_api::dependency::Locks,
    ready: Arc<std::sync::atomic::AtomicBool>,
}
#[allow(clippy::too_many_arguments)]
async fn run(
    host: &Arc<ControlHost>,
    owner: &str,
    id: &str,
    instance: &str,
    guest: Arc<Mutex<Guest>>,
    manifest: &acheflow_control::extensions::GuestManifest,
    mut forward: tokio::sync::mpsc::Receiver<Value>,
    mut context: Dependencies,
) -> Result<(), String> {
    let mut events = host.events.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let key = (owner.to_owned(), context.project.clone(), id.to_owned());
    let check = |links: &mut acheflow_extension_api::dependency::Locks| -> Result<(), String> {
        if host
            .runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_none_or(|w| w.project_id != context.project)
        {
            return Err("project changed".into());
        }
        links.retain(|_, b| {
            host.extension_is_live(owner, &b.provider, &context.generations[&b.provider])
        });
        for (feature, r) in &manifest.dependencies.requires {
            if !r.optional && !links.contains_key(feature) {
                return Err(format!("required dependency lost: {feature}"));
            }
        }
        Ok(())
    };
    let mut storage = host
        .extension_storage
        .lock()
        .unwrap()
        .get(&key)
        .cloned()
        .unwrap_or(Value::Null);
    let mut calls = 0usize;
    let mut pending = std::collections::VecDeque::from([json!({"type":"start"})]);
    loop {
        if !host.extension_is_live(owner, id, instance) {
            return Ok(());
        }
        check(&mut context.links)?;
        if pending.len() > 512 {
            return Err("extension event queue exceeded".into());
        }
        if let Some(mut input) = pending.pop_front() {
            input["api_version"] = json!(acheflow_extension_api::API_VERSION);
            input["workspace_id"] = json!(owner);
            input["extension_id"] = json!(id);
            input["instance_id"] = json!(instance);
            input["now_ms"] = json!(now_ms());
            if input["request_id"].is_null() {
                input["request_id"] = json!(format!(
                    "{}:{}",
                    now_ms(),
                    acheflow_media_api::workspace::new_token()
                ));
            }
            {
                let snapshot = host.runtime.workspace.read().unwrap();
                let workspace = snapshot
                    .as_ref()
                    .filter(|w| w.project_id == context.project && w.id == owner)
                    .ok_or("Project changed")?;
                input["config"] = workspace
                    .extensions
                    .get(id)
                    .map(|s| json!(s.config))
                    .unwrap_or_else(|| json!({}));
                crate::contributions::guest_input(
                    &mut input,
                    manifest,
                    &workspace.project,
                    &context.links,
                );
            }
            if input["type"] == "entry" {
                let call =
                    serde_json::from_value(input["call"].clone()).map_err(|_| "invalid entry")?;
                let config = serde_json::from_value(input["config"].clone())
                    .map_err(|_| "invalid settings")?;
                if manifest.resolve_entry(&call, &config).is_err() {
                    continue;
                }
            }
            input["storage"] = storage.clone();
            if !manifest.source_types.is_empty() {
                let workspace = host.runtime.workspace.read().unwrap();
                let sources=workspace.as_ref().filter(|w|w.id==owner).into_iter().flat_map(|w|&w.sources).filter_map(|source|{
                    let acheflow_media_api::visual::SourceKind::Extension(config)=&source.kind else{return None};
                    if config.extension_id!=id{return None}
                    let spec=manifest.source_types.iter().find(|t|t.id==config.type_id && t.accepts(&config.settings))?;
                    let mut config=config.clone();
                    for field in &spec.settings{
                        if let Some(value)=&field.default_value{config.settings.entry(field.id.clone()).or_insert_with(||value.clone());}
                    }
                    Some(json!({"id":source.id,"name":source.name,"resolution":source.resolution,"kind":acheflow_media_api::visual::SourceKind::Extension(config),"schema_version":spec.schema_version}))
                }).collect::<Vec<_>>();
                input["sources"] = json!(sources);
            }
            let scene_project = if manifest.capabilities.iter().any(|c| c == "scene") {
                let state = host.snapshot(0, 1);
                input["state"] = json!({"workspace_id":state.workspace_id,"project_id":state.project_id,"revision":state.revision,"scenes":state.scenes});
                state.project_id
            } else {
                None
            };
            let depth = input["depth"].as_u64().unwrap_or(0).min(255) as u8;
            if !context.links.is_empty() {
                input["dependencies"] = json!(context.links);
            }
            let effects = invoke(&guest, input).await?;
            if context.started.is_some() && !manifest.contributions.is_empty() {
                check(&mut context.links)?;
                host.activate_contributions(
                    owner,
                    instance,
                    manifest,
                    &context.project,
                    &context.links,
                )?;
            }
            context
                .ready
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(tx) = context.started.take() {
                let _ = tx.send(());
            }
            for effect in effects {
                if !host.extension_is_live(owner, id, instance) {
                    return Ok(());
                }
                check(&mut context.links)?;
                match effect["type"].as_str() {
                    Some("http" | "websocket") => {
                        return Err("server extensions cannot perform provider I/O".into());
                    }
                    Some("service_call") => {
                        calls += 1;
                        if calls > 32 {
                            return Err("service request limit".into());
                        }
                        let feature = effect["feature"]
                            .as_str()
                            .ok_or("missing service feature")?;
                        let binding = context.links.get(feature).ok_or("undeclared service")?;
                        let provider = host
                            .extension(&binding.provider)
                            .ok_or("provider removed")?;
                        let token = &context.generations[&binding.provider];
                        let live = || {
                            host.extension_is_live(owner, id, instance)
                                && host.extension_is_live(owner, &binding.provider, token)
                                && host.package_execution_allowed(id)
                                && host.package_execution_allowed(&binding.provider)
                        };
                        if !live() {
                            return Err("service unavailable".into());
                        }
                        let reply = acheflow_control::extensions::service(
                            &provider.module,
                            &provider.manifest,
                            id,
                            binding,
                            &effect["value"],
                        )?;
                        if !live() {
                            return Err("service retired".into());
                        }
                        pending.push_back(
                            json!({"type":"service_result","feature":feature,"value":reply}),
                        );
                    }
                    Some("storage") => {
                        if serde_json::to_vec(&effect["value"])
                            .map_err(|_| "invalid storage value")?
                            .len()
                            > 65536
                        {
                            return Err("extension storage exceeds 64 KiB".into());
                        }
                        storage = effect["value"].clone();
                        {
                            let mut saved = host.extension_storage.lock().unwrap();
                            if !saved.contains_key(&key) && saved.len() >= 256 {
                                return Err("extension storage namespace limit reached".into());
                            }
                            saved.insert(key.clone(), storage.clone());
                        }
                    }
                    Some("scene") => {
                        let request = ControlRequest {
                            project_id: scene_project.clone().ok_or("no active project")?,
                            workspace_id: owner.into(),
                            request_id: effect["request_id"]
                                .as_str()
                                .ok_or("scene effects require request_id")?
                                .into(),
                            expected_revision: effect["expected_revision"]
                                .as_u64()
                                .ok_or("scene effects require expected_revision")?,
                            action: ControlAction::SetScene {
                                scene_id: effect["scene_id"]
                                    .as_u64()
                                    .and_then(|id| u32::try_from(id).ok())
                                    .ok_or("invalid scene id")?,
                                spatial: serde_json::from_value(effect["spatial"].clone())
                                    .map_err(|_| "invalid extension scene")?,
                            },
                        };
                        host.apply_extension_scene(request)?;
                    }
                    Some("failure") => {
                        let message = effect["message"]
                            .as_str()
                            .ok_or("missing extension failure message")?
                            .chars()
                            .take(500)
                            .collect();
                        let mut services = host.services.lock().unwrap();
                        if let Some(status) = services.extensions.iter_mut().find(|s| s.id == id) {
                            status.error = Some(message);
                        }
                    }
                    _ => {
                        let fatal = effect["type"] == "status" && effect["state"] == "failed";
                        host.publish_from(owner, id, instance, effect, depth.saturating_add(1))
                            .await?;
                        if fatal {
                            return Err("Extension reported a fatal failure; disable and enable it to restart".into());
                        }
                    }
                }
            }
            continue;
        }
        calls = 0;
        tokio::select! {
            input=forward.recv()=>match input {Some(input)=>pending.push_back(input),None=>return Ok(())},
            _=tick.tick()=>pending.push_back(json!({"type":"tick"})),
            event=events.recv()=>match event {
                Ok(event) if event["workspace_id"]==owner && (event["target"]==id || (event["target"].is_null() && event["origin"]!=id && event["name"].as_str().is_some_and(|name|manifest.subscriptions.iter().any(|s|s==name))))=>{
                    if event["type"]!="command" || event["name"].as_str().is_some_and(|name|manifest.subscriptions.iter().any(|s|s==name)) {pending.push_back(event);}
                },Ok(_)=>{},Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>return Err("Event cursor gap; restart the extension to reconnect".into()),Err(_)=>return Ok(()),
            },
        }
    }
}
