//! Host-owned service definitions. Profiles never participate in authorization.
use crate::{control::ControlHost, live::RuntimeState};
use acheflow_media_api::server::*;
use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, RwLock},
};
use tokio_util::sync::CancellationToken;

/// Host binding for an installed extension. The host supplies the owner,
/// independently of the untrusted definition. Probes must not block.
pub trait Implementation: Send + Sync {
    fn ready(&self) -> bool;
    fn in_use(&self) -> bool;
}
#[derive(Clone)]
pub struct Registry {
    pub projects: acheflow_media_api::projects::ProjectTypes,
    definitions: BTreeMap<String, Services>,
    providers: BTreeMap<String, Arc<dyn Implementation>>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            projects: Default::default(),
            definitions: builtins(),
            providers: Default::default(),
        }
    }
}
use acheflow_media_api::projects::qualified as valid;
impl Registry {
    pub(crate) fn validate_all(&self) -> Result<(), String> {
        self.validate(&self.definitions.keys().cloned().collect())?;
        for d in self.projects.descriptors() {
            if d.required
                .iter()
                .chain(&d.optional)
                .any(|s| !self.definitions.contains_key(s))
            {
                return Err(format!("{}: unknown service", d.id));
            }
        }
        Ok(())
    }
    pub fn register(
        &mut self,
        owner: &str,
        id: &str,
        requires: Services,
        provider: Arc<dyn Implementation>,
    ) -> Result<(), String> {
        if !valid(id)
            || matches!(owner, "acheflow" | "ui")
            || id.split_once(':').unwrap().0 != owner
            || self.definitions.contains_key(id)
            || requires.iter().any(|d| !valid(d))
        {
            return Err("Invalid, foreign or duplicate service definition".into());
        }
        self.definitions.insert(id.into(), requires);
        self.providers.insert(id.into(), provider);
        Ok(())
    }
    pub fn validate(&self, selected: &Services) -> Result<Vec<String>, String> {
        let mut pending = selected.clone();
        let mut order = vec![];
        for id in selected {
            let deps = self.definitions.get(id).ok_or("Unknown service")?;
            if let Some(dep) = deps.difference(selected).next() {
                return Err(format!("{id} requires {dep}"));
            }
        }
        while !pending.is_empty() {
            let id = pending
                .iter()
                .find(|id| self.definitions[*id].is_disjoint(&pending))
                .ok_or("Service dependency cycle")?
                .clone();
            pending.remove(&id);
            order.push(id);
        }
        Ok(order)
    }
    fn report(&self, selected: &Services, failed: &BTreeMap<String, String>) -> Vec<ServiceStatus> {
        let mut rows: BTreeMap<_, _> = self
            .definitions
            .iter()
            .map(|(id, requires)| {
                (
                    id.clone(),
                    ServiceStatus {
                        id: id.clone(),
                        requires: requires.clone(),
                        state: Availability::Disabled,
                        reason: None,
                    },
                )
            })
            .collect();
        for id in self
            .validate(selected)
            .expect("validated service configuration")
        {
            let blocker = self.definitions[&id].iter().find(|d| !rows[*d].ready());
            let (state, reason) = if let Some(dep) = blocker {
                (Availability::Blocked, Some(format!("Requires {dep}")))
            } else if let Some(reason) = failed.get(&id) {
                (Availability::Failed, Some(reason.clone()))
            } else if self.providers.get(&id).is_some_and(|p| !p.ready()) {
                (
                    Availability::Failed,
                    Some("Implementation unavailable".into()),
                )
            } else {
                (Availability::Ready, None)
            };
            let row = rows.get_mut(&id).unwrap();
            row.state = state;
            row.reason = reason;
        }
        rows.into_values().collect()
    }
}
struct Running {
    desired: Services,
    base: Registry,
    registry: Registry,
    selected: Services,
    failed: BTreeMap<String, String>,
    listener: Option<(CancellationToken, tokio::task::JoinHandle<()>)>,
}
pub(crate) struct ServicesState {
    inner: RwLock<Running>,
    gate: tokio::sync::RwLock<()>,
}
impl Default for ServicesState {
    fn default() -> Self {
        Self {
            inner: RwLock::new(Running {
                desired: Default::default(),
                base: Registry::default(),
                registry: Registry::default(),
                selected: preset("Full Studio"),
                failed: Default::default(),
                listener: None,
            }),
            gate: Default::default(),
        }
    }
}
impl ServicesState {
    pub(crate) fn check_selection(&self, registry: &Registry) -> Result<(), String> {
        let r = self.inner.read().unwrap();
        registry.validate(&r.selected).map(|_| ())
    }
    pub(crate) fn base(&self) -> Registry {
        self.inner.read().unwrap().base.clone()
    }
    pub(crate) fn publish(&self, registry: Registry) {
        let mut r = self.inner.write().unwrap();
        let selected: Services = r
            .desired
            .iter()
            .filter(|id| registry.definitions.contains_key(*id))
            .cloned()
            .collect();
        if !r.desired.is_empty() && registry.validate(&selected).is_ok() {
            r.selected = selected;
        } else {
            r.selected
                .retain(|id| registry.definitions.contains_key(id));
        }
        r.registry = registry;
    }
    pub fn project_types(&self) -> acheflow_media_api::projects::ProjectTypes {
        self.inner.read().unwrap().registry.projects.clone()
    }
    pub fn infrastructure(&self) {
        self.inner.write().unwrap().selected = preset("Moderation Server");
    }
    pub fn report(&self) -> Vec<ServiceStatus> {
        let running = self.inner.read().unwrap();
        running.registry.report(&running.selected, &running.failed)
    }
    pub fn ready(&self, id: &str) -> bool {
        self.report().iter().any(|s| s.id == id && s.ready())
    }
    pub fn required(path: &str) -> Option<&'static str> {
        if path.starts_with("/api/live/") && path != "/api/live/status"
            || path.starts_with("/api/media/") && path != "/api/media/capabilities"
        {
            Some(LIVE)
        } else if path == "/api/media/capabilities" {
            Some(MEDIA)
        } else if path == "/api/relay" || path.starts_with("/api/relay/") {
            Some(RELAY)
        } else if path.starts_with("/api/moderation/")
            || path.starts_with("/api/project-events")
            || path == "/api/project-chat-history"
            || path == "/api/access/actions/authorize"
        {
            Some(MODERATION)
        } else {
            None
        }
    }
    pub async fn enter(&self, id: &str) -> Option<tokio::sync::RwLockReadGuard<'_, ()>> {
        let lease = self.gate.read().await;
        self.ready(id).then_some(lease)
    }
    pub async fn stop_listener(&self) {
        let listener = self.inner.write().unwrap().listener.take();
        if let Some((stop, task)) = listener {
            stop.cancel();
            let _ = task.await;
        }
    }
}

pub(crate) struct Manager {
    pub host: Arc<ControlHost>,
    pub path: PathBuf,
    pub tls: TlsFiles,
}
impl Manager {
    pub async fn start(&self, registry: Registry) -> Result<(), String> {
        let mut selected: Services = match std::env::var("ACHEFLOW_SERVICES") {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| e.to_string())?,
            Err(std::env::VarError::NotPresent) => match std::fs::read(&self.path) {
                Ok(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string())?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => preset("Full Studio"),
                Err(e) => return Err(e.to_string()),
            },
            Err(e) => return Err(e.to_string()),
        };
        let desired = selected.clone();
        selected.retain(|s| {
            registry.definitions.contains_key(s) || !valid(s) || s.starts_with("acheflow:")
        });
        registry.validate(&selected)?;
        let state = &self.host.runtime.services;
        {
            let mut r = state.inner.write().unwrap();
            r.base = registry.clone();
            r.registry = registry;
            r.selected.clear();
        }
        self.apply(selected, None).await?;
        state.inner.write().unwrap().desired = desired;
        Ok(())
    }
    async fn apply(
        &self,
        selected: Services,
        grant: Option<&crate::access::DeviceGrant>,
    ) -> Result<(), String> {
        let runtime = &self.host.runtime;
        let state = &runtime.services;
        let _exclusive = state.gate.write().await;
        let _command = self.host.command_lock.lock().await;
        let (old, registry) = {
            let r = state.inner.read().unwrap();
            (r.selected.clone(), r.registry.clone())
        };
        registry.validate(&selected)?;
        let removed = |id: &str| old.contains(id) && !selected.contains(id);
        if removed(LIVE) && runtime.live_in_use().await
            || removed(RELAY) && runtime.relay.active().await
            || registry
                .providers
                .iter()
                .any(|(id, p)| removed(id) && p.in_use())
        {
            return Err("Service in use by an active project".into());
        }
        let scan = if selected.contains(MEDIA) && !state.ready(MEDIA) {
            Some(crate::ffmpeg::discover().await)
        } else {
            None
        };
        let media_ok = scan.as_ref().is_none_or(|m| m.available);
        let mut failures = BTreeMap::new();
        if !media_ok {
            failures.insert(MEDIA.into(), "FFmpeg unavailable".into());
        }
        let listener = if selected.contains(LIVE) && media_ok && !state.ready(LIVE) {
            match self.bind(runtime).await {
                Ok(pair) => Some(pair),
                Err(message) => {
                    failures.insert(LIVE.into(), message);
                    None
                }
            }
        } else {
            None
        };
        // Keep collectors from racing a stop between the use check and publication.
        let _idle = if removed(MODERATION) {
            Some(
                self.host
                    .providers
                    .hold_idle()
                    .await
                    .ok_or("Service in use by an active project")?,
            )
        } else {
            None
        };
        if let Some(grant) = grant {
            if !grant
                .current()
                .is_some_and(|p| p.allows(acheflow_media_api::access::Permission::ServerConfigure))
            {
                return Err("Server configuration permission revoked".into());
            }
            let tmp = self.path.with_extension("json.pending");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&selected).unwrap())
                .and_then(|_| std::fs::rename(tmp, &self.path))
                .map_err(|_| "Cannot persist services")?;
        }
        if removed(LIVE) {
            state.stop_listener().await;
        }
        if let Some(scan) = scan {
            *runtime.capabilities.lock().await = scan;
        }
        if removed(MEDIA) {
            *runtime.capabilities.lock().await = Default::default();
        }
        let mut running = state.inner.write().unwrap();
        running.desired = selected.clone();
        running.selected = selected;
        running.failed = failures;
        if let Some((socket, tls)) = listener {
            runtime
                .rtmp_tls
                .store(tls.is_some(), std::sync::atomic::Ordering::Release);
            let stop = runtime.shutdown.child_token();
            let cancel = stop.clone();
            let rt = runtime.clone();
            let task = tokio::spawn(async move {
                if crate::rtmp::serve_until(socket, rt.clone(), tls, cancel)
                    .await
                    .is_err()
                {
                    rt.services
                        .inner
                        .write()
                        .unwrap()
                        .failed
                        .insert(LIVE.into(), "RTMP listener stopped".into());
                }
            });
            running.listener = Some((stop, task));
        }
        Ok(())
    }
    async fn bind(
        &self,
        runtime: &RuntimeState,
    ) -> Result<
        (
            tokio::net::TcpListener,
            Option<axum_server::tls_openssl::OpenSSLConfig>,
        ),
        String,
    > {
        let tls = crate::tls::load(&self.tls).map_err(|_| "Invalid RTMP TLS configuration")?;
        let listener = tokio::net::TcpListener::bind(&runtime.rtmp_address)
            .await
            .map_err(|_| "RTMP listener unavailable")?;
        Ok((listener, tls))
    }
}
pub(crate) async fn save(
    State(manager): State<Arc<Manager>>,
    Extension(grant): Extension<crate::access::DeviceGrant>,
    Json(ids): Json<Services>,
) -> Result<Json<Vec<ServiceStatus>>, (StatusCode, Json<acheflow_media_api::live::ApiError>)> {
    // Finish a committed transition even if the HTTP connection closes.
    tokio::spawn(async move {
        manager.apply(ids, Some(&grant)).await?;
        manager.host.providers.reconcile(&manager.host).await;
        Ok(Json(manager.host.runtime.services.report()))
    })
    .await
    .unwrap_or_else(|_| Err("Service configuration worker stopped".to_string()))
    .map_err(|error| {
        (
            StatusCode::CONFLICT,
            Json(acheflow_media_api::live::ApiError { error }),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Probe(bool);
    impl Implementation for Probe {
        fn ready(&self) -> bool {
            self.0
        }
        fn in_use(&self) -> bool {
            false
        }
    }
    #[test]
    fn registration_is_owned_and_profiles_do_not_limit_extensions() {
        let mut registry = Registry::default();
        let probe = Arc::new(Probe(true));
        for id in [
            "acheflow:live",
            "ui:page",
            "other:cap",
            "demo:Bad",
            "demo:..",
            "demo:a:b",
        ] {
            assert!(
                registry
                    .register("demo", id, Services::new(), probe.clone())
                    .is_err()
            );
        }
        let mut selected = preset("Moderation Server");
        registry
            .register("demo", "demo:archive", selected.clone(), probe.clone())
            .unwrap();
        assert!(
            registry
                .register("demo", "demo:archive", Services::new(), probe)
                .is_err()
        );
        selected.insert("demo:archive".into());
        assert_eq!(
            registry.validate(&selected).unwrap(),
            [MODERATION, "demo:archive"]
        );
        let report = registry.report(&selected, &Default::default());
        assert!(report.iter().any(|s| s.id == "demo:archive" && s.ready()));
        assert!(!preset("Full Studio").contains("demo:archive"));
        let failed = registry.report(&selected, &[(MODERATION.into(), "test".into())].into());
        assert!(
            failed
                .iter()
                .any(|s| s.id == "demo:archive" && s.state == Availability::Blocked)
        );
    }
    #[test]
    fn missing_unknown_and_cyclic_services_are_rejected() {
        let mut registry = Registry::default();
        for (id, dep) in [("demo:a", "demo:b"), ("demo:b", "demo:a")] {
            registry
                .register("demo", id, [dep.into()].into(), Arc::new(Probe(true)))
                .unwrap();
        }
        for selection in [
            vec![LIVE],
            vec![RELAY],
            vec!["demo:unknown"],
            vec!["demo:a", "demo:b"],
        ] {
            assert!(
                registry
                    .validate(&selection.into_iter().map(String::from).collect())
                    .is_err()
            );
        }
        for profile in PROFILES {
            registry.validate(&preset(profile)).unwrap();
        }
    }
}
