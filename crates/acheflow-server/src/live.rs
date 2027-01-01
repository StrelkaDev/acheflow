use crate::{
    compositor::RunningFormat,
    ingest::{Input, Publisher},
};
use acheflow_media_api::{
    MediaCapabilities,
    audio::{MAX_MIXER_EDITS, MixerAck, MixerRequest},
    live::{
        ApiError, ControlRequest, FormatSettingsAck, FormatSettingsEdit, FormatSettingsRequest,
        LiveStatus, ManageOutputsRequest, MediaTelemetry, MeterReading, MeterTarget, OutputAction,
        OutputProfileAck, OutputProfileRequest, PREVIEW_FRAME_ID_HEADER, RestartOutputRequest,
        SceneEdit, SceneSettingsAck, SceneSettingsRequest, SourceCapture, SourcePreviewRequest,
        SourceSettingsAck, SourceSettingsRequest, StartRequest, StartSavedRequest,
        StopFormatRequest, TakeSceneAck, TakeSceneRequest,
    },
    project_events::{EventInput, ProjectEvent, RunTransition},
    workspace::{Output, Resolution, Workspace},
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, RwLock, Weak, atomic::Ordering},
};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

mod commands;
mod edits;
mod previews;

pub use commands::*;
pub use edits::*;
pub use previews::*;

pub type RuntimeState = Arc<Runtime>;
pub type ApiResult = Result<Json<LiveStatus>, (StatusCode, Json<ApiError>)>;
type InputWorker = tokio::task::JoinHandle<()>;
const SOURCE_PREVIEW_IDLE: std::time::Duration = std::time::Duration::from_secs(7);

struct InputChanges {
    retired: Vec<InputWorker>,
    managed: Vec<Arc<Input>>,
}

pub struct Runtime {
    pub(crate) services: crate::services::ServicesState,
    pub visual_services: RwLock<Option<Arc<Mutex<crate::control::Services>>>>,
    pub control_revision: std::sync::atomic::AtomicU64,
    pub workspace: RwLock<Option<Workspace>>,
    pub(crate) workspace_changed: tokio::sync::Notify,
    pub inputs: Mutex<HashMap<u32, Arc<Input>>>,
    source_previews: Mutex<HashMap<u32, tokio::time::Instant>>,
    pub formats: AsyncMutex<Vec<RunningFormat>>,
    pub control: AsyncMutex<()>,
    pub(crate) relay: crate::relay::Relay,
    pub capabilities: crate::ffmpeg::CapabilityState,
    pub rtmp_address: String,
    pub rtmp_tls: std::sync::atomic::AtomicBool,
    pub shutdown: CancellationToken,
    pub activated: std::sync::atomic::AtomicBool,
    pub(crate) monitor: crate::media_monitor::ServerMonitor,
    saved: Mutex<(u64, Option<crate::workspace_store::Store>)>,
    access: Mutex<Weak<crate::access::Access>>,
}

impl Runtime {
    pub fn new(capabilities: crate::ffmpeg::CapabilityState, rtmp_address: String) -> Arc<Self> {
        let shutdown = CancellationToken::new();
        let relay_bind = rtmp_address
            .parse::<std::net::SocketAddr>()
            .map(|address| address.ip())
            .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into());
        Arc::new(Self {
            services: Default::default(),
            visual_services: RwLock::new(None),
            control_revision: std::sync::atomic::AtomicU64::new(0),
            workspace: RwLock::new(None),
            workspace_changed: tokio::sync::Notify::new(),
            inputs: Mutex::new(HashMap::new()),
            source_previews: Mutex::new(HashMap::new()),
            formats: AsyncMutex::new(vec![]),
            control: AsyncMutex::new(()),
            capabilities,
            rtmp_address,
            rtmp_tls: std::sync::atomic::AtomicBool::new(false),
            relay: crate::relay::Relay::new(relay_bind, shutdown.clone()),
            shutdown,
            activated: std::sync::atomic::AtomicBool::new(false),
            monitor: Default::default(),
            saved: Mutex::new((0, None)),
            access: Mutex::new(Weak::new()),
        })
    }

    pub(crate) async fn live_in_use(&self) -> bool {
        self.activated.load(Ordering::Acquire)
            || !self.formats.lock().await.is_empty()
            || !self.inputs.lock().unwrap().is_empty()
            || !self.source_previews.lock().unwrap().is_empty()
    }

    pub(crate) fn attach_access(&self, access: Weak<crate::access::Access>) {
        *self.access.lock().unwrap() = access;
    }

    pub(crate) fn access(&self) -> Option<Arc<crate::access::Access>> {
        self.access.lock().unwrap().upgrade()
    }

    pub(crate) fn record_live_format(&self, format: &RunningFormat, transition: RunTransition) {
        if let Some(access) = self.access() {
            access.queue_project_event(
                &format.workspace_id,
                EventInput {
                    project_id: Some(format.project_id.clone()),
                    source: "live".into(),
                    occurred_at_ms: crate::control::now_ms(),
                    event: ProjectEvent::LiveFormat {
                        run_id: format.run_id.clone(),
                        orientation: format.orientation,
                        transition,
                    },
                },
            );
        }
    }

    fn preview_link_busy(&self) -> bool {
        self.relay.egress_limit_kbps().is_some_and(|kbps| {
            self.monitor
                .egress_bps()
                .is_some_and(|used| used >= u64::from(kbps) * 800)
        })
    }

    pub(crate) fn start_load_monitoring(&self) {
        self.monitor.start();
    }

    pub async fn status(&self) -> LiveStatus {
        self.status_snapshot(true).await
    }

    async fn status_snapshot(&self, include_load: bool) -> LiveStatus {
        let live_ready = self.services.ready(acheflow_media_api::server::LIVE);
        let running = self.formats.lock().await;
        let relay_active = self.relay.active().await;
        let workspace = self.workspace.read().unwrap();
        let workspace = workspace.as_ref();
        let workspace_id = workspace.map(|workspace| workspace.id.clone());
        let sources = self
            .inputs
            .lock()
            .unwrap()
            .values()
            .map(|i| i.status())
            .collect();
        let formats = running
            .iter()
            .map(|format| {
                let workspace = format.pinned.as_ref().map(|p| &p.workspace).or(workspace);
                let scene = workspace.and_then(|workspace| {
                    let id = workspace.active(format.orientation)?;
                    workspace.scenes.iter().find(|scene| scene.id == id)
                });
                let outputs = workspace
                    .map(|w| w.stream(format.orientation).outputs.as_slice())
                    .unwrap_or_default();
                format.status(scene, outputs)
            })
            .collect();
        LiveStatus {
            egress_limit_kbps: self.relay.egress_limit_kbps(),
            relay_active,
            stop_output_supported: true,
            activated: self.activated.load(Ordering::Acquire),
            edit_revision: workspace.map_or(0, |workspace| workspace.edit_revision),
            workspace_id,
            project_id: workspace.map(|w| w.project_id.clone()),
            rtmp_address: if live_ready {
                self.rtmp_address.clone()
            } else {
                String::new()
            },
            rtmp_tls: live_ready && self.rtmp_tls.load(Ordering::Relaxed),
            sources,
            formats,
            server_load: if include_load {
                self.monitor.samples_since(None)
            } else {
                Vec::new()
            },
        }
    }

    async fn telemetry(&self, include_load: bool, after: Option<u64>) -> MediaTelemetry {
        let (workspace_id, project_id, edit_revision, meters, render) = {
            let formats = self.formats.lock().await;
            let workspace = self.workspace.read().unwrap();
            let mut meters = Vec::new();
            for input in self.inputs.lock().unwrap().values() {
                meters.extend(input.audio_tracks.lock().unwrap().values().map(|track| {
                    MeterReading {
                        target: MeterTarget::Source {
                            source_id: input.config.id,
                            track_id: track.id,
                        },
                        meter: track.meter(),
                    }
                }));
            }
            for format in formats.iter() {
                format.meters(&mut meters);
            }
            (
                workspace.as_ref().map(|workspace| workspace.id.clone()),
                workspace.as_ref().map(|w| w.project_id.clone()),
                workspace
                    .as_ref()
                    .map_or(0, |workspace| workspace.edit_revision),
                meters,
                formats
                    .iter()
                    .map(|format| format.render_telemetry())
                    .collect(),
            )
        };
        MediaTelemetry {
            load_host: None,
            workspace_id,
            project_id,
            edit_revision,
            meters,
            render,
            server_load: if include_load {
                self.monitor.samples_since(after)
            } else {
                Vec::new()
            },
        }
    }

    pub(crate) fn execution_directory(&self) -> Option<std::path::PathBuf> {
        self.saved
            .lock()
            .unwrap()
            .1
            .as_ref()
            .map(crate::workspace_store::Store::execution_directory)
    }

    pub fn attach_store(&self, store: crate::workspace_store::Store) -> Result<(), String> {
        let (revision, workspace) = store.load()?;
        let mut current = self.workspace.write().unwrap();
        *current = workspace;
        *self.saved.lock().unwrap() = (revision, Some(store));
        let mut random = [0; 8];
        openssl::rand::rand_bytes(&mut random)
            .map_err(|_| "Cannot establish server control generation.")?;
        self.control_revision.store(
            u64::from_le_bytes(random) & ((1u64 << 52) - 1),
            Ordering::Release,
        );
        self.activated.store(false, Ordering::Release);
        Ok(())
    }
    pub(crate) fn revision_for(&self, current: &Option<Workspace>) -> u64 {
        self.saved
            .lock()
            .unwrap()
            .0
            .max(current.as_ref().map(|w| w.edit_revision).unwrap_or(0))
    }
    pub fn saved_state(&self) -> (u64, Option<Workspace>) {
        let current = self.workspace.read().unwrap();
        (self.revision_for(&current), current.clone())
    }
    pub(crate) fn saved_project(&self) -> acheflow_media_api::server_workspace::SavedProject {
        self.saved_project_and_rules().0
    }

    pub(crate) fn saved_project_and_rules(
        &self,
    ) -> (
        acheflow_media_api::server_workspace::SavedProject,
        Option<acheflow_media_api::server_workspace::SharedExecutorRules>,
    ) {
        use acheflow_media_api::server_workspace::{SavedProject, WorkspaceSummary};
        let current = self.workspace.read().unwrap();
        (
            SavedProject {
                revision: self.revision_for(&current),
                summary: current.as_ref().map(|workspace| WorkspaceSummary {
                    project_id: workspace.project_id.clone(),
                    id: workspace.id.clone(),
                    name: workspace.name.chars().take(160).collect(),
                }),
            },
            current
                .as_ref()
                .map(|workspace| workspace.executor_rules.clone()),
        )
    }
    // Caller holds the host command and runtime control locks.
    pub(crate) async fn delete_saved(
        &self,
        target: &acheflow_media_api::server_workspace::ProjectTarget,
        revision: u64,
    ) -> Result<(), String> {
        let formats = self.formats.lock().await;
        if !formats.is_empty()
            || self.relay.active().await
            || self.activated.load(Ordering::Acquire)
            || !self.inputs.lock().unwrap().is_empty()
        {
            return Err(
                "conflict: Stop streams, Relay, previews and sources before deleting.".into(),
            );
        }
        let mut current = self.workspace.write().unwrap();
        if current
            .as_ref()
            .is_none_or(|w| !target.matches(w) || w.edit_revision != revision)
        {
            return Err("conflict: Saved project changed. Refresh before deleting.".into());
        }
        self.commit(&mut current, None)
    }

    fn commit(
        &self,
        current: &mut Option<Workspace>,
        mut next: Option<Workspace>,
    ) -> Result<(), String> {
        let mut saved = self.saved.lock().unwrap();
        let revision = saved
            .0
            .max(current.as_ref().map(|w| w.edit_revision).unwrap_or(0))
            .checked_add(1)
            .ok_or("Workspace revision exhausted.")?;
        if let Some(workspace) = &mut next {
            workspace.edit_revision = revision;
            workspace.server_url.clear();
        }
        if let Some(w) = &next {
            let status = self
                .services
                .project_types()
                .check(&w.project, &self.services.report());
            if !status.blockers.is_empty() {
                return Err(status.blockers.join(", "));
            }
            if let Some(old) = current.as_ref().filter(|v| v.same_project(w))
                && (old.project.type_id != w.project.type_id
                    || old.project.data_schema_version != w.project.data_schema_version
                    || old.project.settings_schema_version != w.project.settings_schema_version)
            {
                return Err("Project type or schema changed".into());
            }
        }
        if let Some(access) = self.access() {
            access.checkpoint(current.as_ref(), next.as_ref())?;
        }
        if let Some(store) = &saved.1 {
            store.save(revision, next.as_ref(), current.as_ref())?;
        }
        saved.0 = revision;
        let changed =
            current.as_ref().map(Workspace::target) != next.as_ref().map(Workspace::target);
        *current = next;
        if changed {
            self.workspace_changed.notify_one();
        }
        self.control_revision.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    pub fn update_workspace(
        &self,
        owner: &str,
        update: impl FnOnce(&mut Workspace) -> Result<(), String>,
    ) -> Result<(), String> {
        self.update_workspace_checked(owner, None, update)
            .map(|_| ())
    }

    pub(crate) fn update_workspace_checked(
        &self,
        owner: &str,
        expected: Option<u64>,
        update: impl FnOnce(&mut Workspace) -> Result<(), String>,
    ) -> Result<u64, String> {
        let mut current = self.workspace.write().unwrap();
        if expected.is_some_and(|revision| revision != self.revision_for(&current)) {
            return Err(
                "conflict: Workspace changed on the server. Refresh before retrying.".into(),
            );
        }
        let mut next = current
            .as_ref()
            .filter(|w| w.id == owner)
            .cloned()
            .ok_or("conflict: workspace changed")?;
        update(&mut next)?;
        validate(&next)?;
        self.commit(&mut current, Some(next))?;
        Ok(self.revision_for(&current))
    }
    pub(crate) async fn install(
        &self,
        mut workspace: Workspace,
        activate: bool,
    ) -> Result<(), String> {
        workspace.executor_rules = Default::default();
        workspace.migrate_spatial();
        validate(&workspace)?;
        let srt_available = self.capabilities.lock().await.srt_input;
        let formats = self.formats.lock().await;
        let InputChanges { retired, managed } =
            self.install_inputs(workspace, activate, &formats)?;
        for worker in retired {
            let _ = worker.await;
        }
        for input in managed {
            self.start_input(&input, srt_available).await;
        }
        Ok(())
    }

    async fn start_input(&self, input: &Arc<Input>, srt_available: bool) {
        use acheflow_media_api::visual::SourceKind;
        match &input.config.kind {
            SourceKind::Srt { port } => match self.rtmp_address.parse::<std::net::SocketAddr>() {
                Ok(mut address) if srt_available => {
                    address.set_port(*port);
                    crate::srt_input::start(input, address, &self.shutdown);
                }
                _ => {
                    let worker = input.stop_managed();
                    if let Some(worker) = worker {
                        let _ = worker.await;
                    }
                    *input.error.lock().unwrap() =
                        Some("SRT listener is unavailable on this server".into());
                }
            },
            SourceKind::Camera { .. } => {
                crate::camera_input::start(input, &self.shutdown);
            }
            SourceKind::ApplicationAudio { .. } => {
                crate::application_audio::start(input, &self.shutdown);
            }
            SourceKind::Microphone { .. } => {
                crate::microphone_input::start(input, &self.shutdown);
            }
            _ => {}
        }
    }

    async fn remove_input(&self, id: u32) {
        let input = self.inputs.lock().unwrap().remove(&id);
        if let Some(input) = input {
            input.disconnect();
            if let Some(worker) = input.stop_managed() {
                let _ = worker.await;
            }
        }
    }

    async fn renew_source_preview(
        self: &Arc<Self>,
        request: SourcePreviewRequest,
    ) -> Result<(), String> {
        let _control = self.control.lock().await;
        if self.shutdown.is_cancelled() {
            return Err("Media server is shutting down".into());
        }
        let id = request.source_id;
        let source = {
            let workspace = self.workspace.read().unwrap();
            let workspace = workspace
                .as_ref()
                .filter(|workspace| {
                    workspace.id == request.workspace_id
                        && workspace.project_id == request.project_id
                })
                .ok_or(
                    "conflict: Workspace must be saved on this server before previewing a source",
                )?;
            workspace
                .sources
                .iter()
                .find(|source| source.id == id && source.kind.is_media_input())
                .cloned()
                .ok_or("Save the media source before previewing it")?
        };
        if self.activated.load(Ordering::Acquire) {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + SOURCE_PREVIEW_IDLE;
        {
            let mut previews = self.source_previews.lock().unwrap();
            if let Some(current) = previews.get_mut(&id) {
                *current = deadline;
                return Ok(());
            }
        }
        let srt_available = self.capabilities.lock().await.srt_input;
        let input = Arc::new(Input::new(source));
        self.source_previews.lock().unwrap().insert(id, deadline);
        self.inputs.lock().unwrap().insert(id, input.clone());
        tokio::spawn(self.clone().expire_source_preview(input.clone()));
        self.start_input(&input, srt_available).await;
        Ok(())
    }

    async fn expire_source_preview(self: Arc<Self>, input: Arc<Input>) {
        let id = input.config.id;
        loop {
            let deadline = self.source_previews.lock().unwrap().get(&id).copied();
            let Some(deadline) = deadline else {
                return;
            };
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                _ = tokio::time::sleep_until(deadline) => {}
            }
            let _control = self.control.lock().await;
            if self
                .inputs
                .lock()
                .unwrap()
                .get(&id)
                .is_none_or(|current| !Arc::ptr_eq(current, &input))
            {
                return;
            }
            let expired = {
                let mut previews = self.source_previews.lock().unwrap();
                match previews.get(&id) {
                    None => return,
                    Some(deadline) if *deadline <= tokio::time::Instant::now() => {
                        previews.remove(&id);
                        true
                    }
                    Some(_) => false,
                }
            };
            if expired {
                self.remove_input(id).await;
                return;
            }
        }
    }

    async fn refresh_source_capture(&self, id: u32) {
        if !self.activated.load(Ordering::Acquire) {
            if self.source_previews.lock().unwrap().remove(&id).is_some() {
                self.remove_input(id).await;
            }
            return;
        }
        let source = self
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .and_then(|workspace| {
                workspace
                    .sources
                    .iter()
                    .find(|source| source.id == id && source.kind.is_media_input())
                    .cloned()
            });
        let Some(source) = source else {
            self.remove_input(id).await;
            return;
        };
        let (input, retired) = {
            let mut inputs = self.inputs.lock().unwrap();
            let capture = SourceCapture::of(&source);
            if inputs
                .get(&id)
                .is_some_and(|input| capture.matches(&input.config))
            {
                return;
            }
            let input = Arc::new(Input::new(source));
            let retired = inputs.insert(id, input.clone()).and_then(|old| {
                old.disconnect();
                old.stop_managed()
            });
            (input, retired)
        };
        if let Some(worker) = retired {
            let _ = worker.await;
        }
        let srt_available = self.capabilities.lock().await.srt_input;
        self.start_input(&input, srt_available).await;
    }

    fn install_inputs(
        &self,
        mut workspace: Workspace,
        activate: bool,
        formats: &[RunningFormat],
    ) -> Result<InputChanges, String> {
        let mut current = self.workspace.write().unwrap();
        if workspace.edit_revision != self.revision_for(&current) {
            return Err("conflict: Workspace changed on the server. Refresh or explicitly resolve your local edits before applying.".into());
        }
        if let Some(previous) = current
            .as_ref()
            .filter(|previous| previous.same_project(&workspace))
        {
            workspace
                .executor_rules
                .clone_from(&previous.executor_rules);
        }
        if formats.iter().any(|f| f.pinned.is_some()) {
            return Err("conflict: Stop the shared preview before replacing local inputs.".into());
        }
        if !formats.is_empty() {
            let old = current
                .as_ref()
                .ok_or("conflict: another workspace is running")?;
            if !activate || !old.same_project(&workspace) {
                return Err(
                    "conflict: Stop streaming before replacing the server workspace.".into(),
                );
            }
            for format in formats {
                if !old.same_output_profile(&workspace, format.orientation) {
                    return Err("Stop streaming before changing resolution, FPS or outputs. Scene layers, mixers and audio routes can be changed live.".into());
                }
            }
        }
        let mut inputs = self.inputs.lock().unwrap();
        let switching = current
            .as_ref()
            .is_some_and(|old| !old.same_project(&workspace));
        if (!activate || switching)
            && self.activated.load(Ordering::Acquire)
            && inputs
                .values()
                .any(|input| input.connected.load(Ordering::Acquire))
        {
            return Err(
                "conflict: Deactivate connected sources before replacing the server workspace."
                    .into(),
            );
        }
        // Publish neither the new configuration nor input cancellations until saving succeeds.
        self.commit(&mut current, Some(workspace))?;
        // Matching inputs are promoted in place. Their preview expiry tasks
        // no longer own them after activation or workspace replacement.
        self.source_previews.lock().unwrap().clear();
        let workspace = current.as_ref().unwrap();
        let mut retired = Vec::new();
        inputs.retain(|id, input| {
            let keep = activate
                && !switching
                && workspace.sources.iter().any(|s| {
                    s.kind.is_media_input()
                        && s.id == *id
                        && s.kind == input.config.kind
                        && s.key == input.config.key
                        && s.url == input.config.url
                });
            if !keep {
                input.disconnect();
                retired.extend(input.stop_managed());
            }
            keep
        });
        if activate {
            for source in workspace.sources.iter().filter(|s| s.kind.is_media_input()) {
                inputs
                    .entry(source.id)
                    .or_insert_with(|| Arc::new(Input::new(source.clone())));
            }
        }
        self.activated.store(activate, Ordering::Release);
        let managed = inputs
            .values()
            .filter(|i| !i.config.kind.is_rtmp())
            .cloned()
            .collect();
        Ok(InputChanges { retired, managed })
    }
    async fn apply(&self, workspace: Workspace) -> Result<(), String> {
        // Switching projects within a workspace requires an explicit import
        // with the expected current project, even if revisions happen to match.
        if self
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|active| {
                active.id == workspace.id && active.project_id != workspace.project_id
            })
        {
            return Err("conflict: Another project is active in this workspace.".into());
        }
        self.install(workspace, true).await
    }

    pub fn authorize(
        &self,
        app: &str,
        key: &str,
        parent: &CancellationToken,
    ) -> Result<Publisher, String> {
        let inputs = self.inputs.lock().unwrap();
        let input = inputs
            .values()
            .find(|input| {
                input.config.kind.is_rtmp()
                    && bool::from(input.config.key.as_bytes().ct_eq(key.as_bytes()))
                    && url::Url::parse(&input.config.url)
                        .is_ok_and(|url| url.path().trim_matches('/') == app)
            })
            .cloned()
            .ok_or("Invalid source token")?;
        input
            .connected
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "This source already has a publisher")?;
        match Publisher::start(input.clone(), parent) {
            Ok(publisher) => Ok(publisher),
            Err(error) => {
                input.connected.store(false, Ordering::Release);
                Err(error)
            }
        }
    }

    pub async fn stop(&self) {
        let formats = std::mem::take(&mut *self.formats.lock().await);
        for format in &formats {
            format.cancel.cancel();
        }
        for format in &formats {
            self.record_live_format(format, RunTransition::Stopped);
        }
        for format in formats {
            format.join().await;
        }
    }
    pub async fn close(&self) {
        self.shutdown.cancel();
        let _control = self.control.lock().await;
        self.stop().await;
        self.relay.stop().await;
        for worker in self.clear_inputs() {
            let _ = worker.await;
        }
    }

    fn clear_inputs(&self) -> Vec<InputWorker> {
        self.source_previews.lock().unwrap().clear();
        self.inputs
            .lock()
            .unwrap()
            .drain()
            .filter_map(|(_, input)| {
                input.disconnect();
                input.stop_managed()
            })
            .collect()
    }
}

pub(crate) fn validate(workspace: &Workspace) -> Result<(), String> {
    workspace.validate_media_configuration()?;
    if workspace.sources.len() > 8 || workspace.scenes.iter().any(|s| s.layers.len() > 32) {
        return Err("At most 8 sources and 32 layers per scene are supported".into());
    }
    for stream in [&workspace.horizontal, &workspace.vertical] {
        if u64::from(stream.base.width) * u64::from(stream.base.height) > 3840 * 2160 {
            return Err(
                "The live compositor supports at most 3840 × 2160 pixels (portrait also supported)"
                    .into(),
            );
        }
    }

    if workspace.horizontal.outputs.len() + workspace.vertical.outputs.len() > 8 {
        return Err("At most 8 outputs are supported".into());
    }
    Ok(())
}

pub(crate) fn validate_destination(
    output: &Output,
    capabilities: &MediaCapabilities,
) -> Result<(), String> {
    validate_destination_settings(output)?;
    if !capabilities.available {
        return Err("FFmpeg is unavailable".into());
    }
    if !capabilities
        .output_codecs(output.protocol)
        .contains(&output.codec)
    {
        return Err(format!(
            "No {} output encoder for {}",
            output.protocol.label(),
            output.codec
        ));
    }
    capabilities.resolve_video_encoder(&output.codec, output.encoder.as_deref())?;
    Ok(())
}

fn validate_destination_settings(output: &Output) -> Result<(), String> {
    output.validate()?;
    crate::output::destination_url(output)?;
    if u64::from(output.resolution.width) * u64::from(output.resolution.height) > 3840 * 2160 {
        return Err("Output resolution exceeds 3840 × 2160 pixels".into());
    }
    Ok(())
}

fn invalid(error: String) -> (StatusCode, Json<ApiError>) {
    (
        if error.starts_with("conflict:") {
            StatusCode::CONFLICT
        } else if error.contains("save workspace") {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        },
        Json(ApiError { error }),
    )
}

#[derive(serde::Deserialize)]
pub(crate) struct LiveStatusQuery {
    include_load: Option<bool>,
}

pub(crate) async fn status(
    State(runtime): State<RuntimeState>,
    Query(query): Query<LiveStatusQuery>,
) -> Json<LiveStatus> {
    Json(
        runtime
            .status_snapshot(query.include_load.unwrap_or(true))
            .await,
    )
}

#[derive(serde::Deserialize)]
pub(crate) struct TelemetryQuery {
    after: Option<u64>,
}

pub(crate) async fn telemetry(
    State(runtime): State<RuntimeState>,
    Extension(principal): Extension<crate::access::Principal>,
    Query(query): Query<TelemetryQuery>,
) -> Json<MediaTelemetry> {
    let include_load = principal.allows(acheflow_media_api::access::Permission::MediaManage);
    let mut snapshot = runtime.telemetry(include_load, query.after).await;
    snapshot.load_host = include_load.then_some(principal.0.server_id);
    Json(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn scoped_scene_save_keeps_program_sources_and_existing_mixer() {
        use acheflow_media_api::{live::SceneContent, workspace::Orientation};
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_source();
        let program = workspace.add_scene(Orientation::Horizontal);
        let other = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(other, workspace.sources[0].id);
        workspace.scenes[1].layers[0].width = 640;
        workspace.scenes[1].audio.buses[0].gain = 81;
        runtime.apply(workspace.clone()).await.unwrap();
        let mut draft = workspace.clone();
        draft.set_active(Orientation::Horizontal, Some(other));
        draft.sources[0].name = "A source edit kept in the draft".into();
        draft.scenes[0].name = "A different scene edit".into();
        draft.scenes[1].layers[0].x = 55;
        draft.scenes[1].audio.buses[0].gain = 33;

        let Json(ack) = save_scene(
            State(runtime.clone()),
            Json(SceneSettingsRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.id.clone(),
                expected_revision: runtime.saved_state().0,
                scene_id: other,
                edit: SceneEdit::Content(SceneContent::of(&draft.scenes[1])),
            }),
        )
        .await
        .unwrap();
        let (revision, stored) = runtime.saved_state();
        let stored = stored.unwrap();
        assert_eq!(revision, ack.revision);
        assert_eq!(stored.active(Orientation::Horizontal), Some(program));
        assert_eq!(stored.sources, workspace.sources);
        assert_eq!(stored.scenes[0].name, workspace.scenes[0].name);
        assert_eq!(stored.scenes[1].layers[0].x, 55);
        assert_eq!(stored.scenes[1].audio.buses[0].gain, 81);

        let new_scene = draft.add_scene(Orientation::Horizontal);
        let Json(_) = save_scene(
            State(runtime.clone()),
            Json(SceneSettingsRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.id,
                expected_revision: ack.revision,
                scene_id: new_scene,
                edit: SceneEdit::Register(draft.scenes.pop().unwrap()),
            }),
        )
        .await
        .unwrap();
        let stored = runtime.saved_state().1.unwrap();
        assert_eq!(stored.active(Orientation::Horizontal), Some(program));
        assert!(stored.scenes.iter().any(|scene| scene.id == new_scene));
    }
    #[tokio::test]
    async fn scoped_source_settings_preserve_unrelated_inputs_and_program() {
        use acheflow_media_api::{live::SourceEdit, workspace::Orientation};
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.add_source();
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene, 2);
        runtime.apply(workspace.clone()).await.unwrap();
        let first = runtime.inputs.lock().unwrap()[&1].clone();
        let second = runtime.inputs.lock().unwrap()[&2].clone();
        let first_connection = CancellationToken::new();
        let second_connection = CancellationToken::new();
        *first.cancel.lock().unwrap() = Some(first_connection.clone());
        *second.cancel.lock().unwrap() = Some(second_connection.clone());
        let request = |source_id, edit| SourceSettingsRequest {
            project_id: workspace.project_id.clone(),
            workspace_id: workspace.id.clone(),
            expected_revision: runtime.saved_state().0,
            source_id,
            edit,
        };

        let Json(_) = save_source(
            State(runtime.clone()),
            Json(request(2, SourceEdit::Name("Renamed".into()))),
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&second, &runtime.inputs.lock().unwrap()[&2]));
        assert!(!second_connection.is_cancelled());

        let mut capture = SourceCapture::of(&workspace.sources[1]);
        capture.key = acheflow_media_api::workspace::new_token();
        let Json(_) = save_source(
            State(runtime.clone()),
            Json(request(2, SourceEdit::Capture(capture.clone()))),
        )
        .await
        .unwrap();
        assert!(second_connection.is_cancelled());
        assert!(capture.matches(&runtime.inputs.lock().unwrap()[&2].config));
        assert!(Arc::ptr_eq(&first, &runtime.inputs.lock().unwrap()[&1]));
        assert!(!first_connection.is_cancelled());

        let Json(_) = save_source(State(runtime.clone()), Json(request(2, SourceEdit::Remove)))
            .await
            .unwrap();
        assert!(!runtime.inputs.lock().unwrap().contains_key(&2));
        let saved = runtime.saved_state().1.unwrap();
        assert_eq!(saved.active(Orientation::Horizontal), Some(scene));
        assert!(saved.scenes[0].layers.is_empty());
        assert!(!first_connection.is_cancelled());
    }

    #[tokio::test]
    async fn adding_a_source_does_not_activate_an_inactive_workspace() {
        use acheflow_media_api::live::SourceEdit;
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        runtime.install(workspace.clone(), false).await.unwrap();
        workspace.add_source();
        let Json(_) = save_source(
            State(runtime.clone()),
            Json(SourceSettingsRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.id,
                expected_revision: runtime.saved_state().0,
                source_id: 1,
                edit: SourceEdit::Register(workspace.sources.remove(0)),
            }),
        )
        .await
        .unwrap();
        assert_eq!(runtime.saved_state().1.unwrap().sources.len(), 1);
        assert!(!runtime.activated.load(Ordering::Acquire));
        assert!(runtime.inputs.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn mixer_updates_are_scoped_to_audio_and_validate_the_whole_batch() {
        use acheflow_media_api::{
            audio::{BusChange, MixerEdit, StripChange, TrackKey},
            workspace::Orientation,
        };
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_source();
        let program = workspace.add_scene(Orientation::Horizontal);
        let draft = workspace.add_scene(Orientation::Horizontal);
        workspace.set_active(Orientation::Horizontal, Some(program));
        runtime.apply(workspace.clone()).await.unwrap();
        let revision = runtime.saved_state().0;
        let gain = MixerEdit::Strip {
            scene: program,
            key: TrackKey {
                source_id: workspace.sources[0].id,
                track_id: 0,
            },
            change: StripChange::Gain(137),
        };
        let request = |expected_revision, edits| MixerRequest {
            project_id: workspace.project_id.clone(),
            workspace_id: workspace.id.clone(),
            expected_revision,
            edits,
        };
        let Json(ack) = edit_mixer(
            State(runtime.clone()),
            Json(request(revision, vec![gain.clone()])),
        )
        .await
        .unwrap();
        let mix = runtime.saved_state().1.unwrap();
        assert_eq!(mix.active(Orientation::Horizontal), Some(program));
        assert_eq!(
            mix.scenes
                .iter()
                .find(|s| s.id == program)
                .unwrap()
                .audio
                .strips[0]
                .gain,
            137
        );
        assert!(
            mix.scenes
                .iter()
                .find(|s| s.id == draft)
                .unwrap()
                .audio
                .strips
                .is_empty()
        );
        assert_eq!(
            edit_mixer(State(runtime.clone()), Json(request(revision, vec![gain])))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let rejected = edit_mixer(
            State(runtime.clone()),
            Json(request(
                ack.revision,
                vec![
                    MixerEdit::Bus {
                        scene: program,
                        bus: 1,
                        change: BusChange::Mute(true),
                    },
                    MixerEdit::Bus {
                        scene: draft,
                        bus: 1,
                        change: BusChange::Gain(300),
                    },
                ],
            )),
        )
        .await;
        assert_eq!(rejected.unwrap_err().0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(runtime.saved_state(), (ack.revision, Some(mix)));
    }
    #[tokio::test]
    async fn preview_session_keeps_enabled_destination_without_starting_encoder() {
        use acheflow_media_api::workspace::{Orientation, Output, Resolution};

        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.horizontal.base = Resolution {
            width: 320,
            height: 240,
        };
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.set_active(Orientation::Horizontal, Some(scene));
        workspace.horizontal.outputs.push(Output {
            protocol: Default::default(),
            name: "Preview test".into(),
            url: "rtmp://127.0.0.1:1/live".into(),
            key: "preview-test".into(),
            resolution: Resolution {
                width: 160,
                height: 90,
            },
            quality: "Custom".into(),
            codec: "h264".into(),
            encoder: None,
            bitrate_kbps: 2000,
            bitrate_mode: Default::default(),
            audio_bitrate_kbps: 128,
            keyframe_interval_secs: 2,
            enabled: true,
            audio: Default::default(),
        });
        let workspace_id = workspace.id.clone();
        let Json(status) = start(
            State(runtime.clone()),
            Json(StartRequest {
                workspace,
                formats: vec![Orientation::Horizontal],
                preview_only: true,
                output: None,
            }),
        )
        .await
        .unwrap();
        assert!(
            runtime
                .workspace
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .horizontal
                .outputs[0]
                .enabled
        );
        assert_eq!(
            status.formats[0].outputs[0].state,
            acheflow_media_api::live::OutputState::Stopped
        );
        assert_eq!(status.formats[0].preview_profiles[0].index, 0);
        assert_eq!(status.formats[0].applied_scene.as_ref().unwrap().id, scene);
        let response = preview(
            State(runtime.clone()),
            Path("horizontal.jpg".into()),
            Query(HashMap::from([
                ("workspace".into(), workspace_id),
                ("output".into(), "0".into()),
            ])),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-frame-width"], "160");
        let outside_format = preview(
            State(runtime.clone()),
            Path("horizontal.jpg".into()),
            Query(HashMap::from([("output".into(), "1".into())])),
        )
        .await;
        assert_eq!(outside_format.status(), StatusCode::NOT_FOUND);
        runtime.stop().await;
        assert!(runtime.status().await.formats.is_empty());
    }
    #[test]
    fn secure_ingest_urls_are_validated_like_plain_rtmp() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.sources[0].url = "rtmps://localhost:1935/live".into();
        assert!(validate(&workspace).is_ok());
        workspace.sources[0].url = "https://localhost:1935/live".into();
        assert!(validate(&workspace).is_err());
        workspace.sources[0].url = "rtmps://localhost:1935".into();
        assert!(validate(&workspace).is_err());
    }
    #[tokio::test]
    async fn offline_preview_resize_does_not_replace_a_registered_input() {
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_source();
        runtime.apply(workspace.clone()).await.unwrap();
        let input = runtime.inputs.lock().unwrap()[&1].clone();
        workspace.sources[0].resolution = acheflow_media_api::workspace::Resolution {
            width: 64,
            height: 64,
        };
        workspace.edit_revision = runtime.saved_state().0;
        runtime.apply(workspace).await.unwrap();
        assert!(Arc::ptr_eq(&input, &runtime.inputs.lock().unwrap()[&1]));
    }
    #[tokio::test]
    async fn unchanged_capture_settings_keep_the_source_preview_connected() {
        use acheflow_media_api::live::SourceEdit;
        let runtime = Runtime::new(Default::default(), "127.0.0.1:0".into());
        let mut workspace = Workspace::default();
        workspace.add_source();
        runtime.install(workspace.clone(), false).await.unwrap();
        runtime
            .renew_source_preview(SourcePreviewRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.id.clone(),
                source_id: 1,
            })
            .await
            .unwrap();
        let input = runtime.inputs.lock().unwrap()[&1].clone();
        let connection = CancellationToken::new();
        *input.cancel.lock().unwrap() = Some(connection.clone());

        let Json(_) = save_source(
            State(runtime.clone()),
            Json(SourceSettingsRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.id,
                expected_revision: runtime.saved_state().0,
                source_id: 1,
                edit: SourceEdit::Capture(SourceCapture::of(&workspace.sources[0])),
            }),
        )
        .await
        .unwrap();

        assert!(!connection.is_cancelled());
        assert!(Arc::ptr_eq(&input, &runtime.inputs.lock().unwrap()[&1]));
        runtime.close().await;
    }
    #[tokio::test]
    async fn activating_sources_promotes_the_preview_input_without_disconnect() {
        let runtime = Runtime::new(Default::default(), "127.0.0.1:0".into());
        let mut workspace = Workspace::default();
        workspace.add_source();
        runtime.install(workspace.clone(), false).await.unwrap();
        let request = SourcePreviewRequest {
            project_id: workspace.project_id.clone(),
            workspace_id: workspace.id.clone(),
            source_id: 1,
        };
        runtime.renew_source_preview(request).await.unwrap();
        let input = runtime.inputs.lock().unwrap()[&1].clone();

        workspace.edit_revision = runtime.saved_state().0;
        runtime.install(workspace, true).await.unwrap();
        assert!(runtime.source_previews.lock().unwrap().is_empty());
        runtime.clone().expire_source_preview(input.clone()).await;
        assert!(Arc::ptr_eq(&input, &runtime.inputs.lock().unwrap()[&1]));
        assert!(runtime.activated.load(Ordering::Acquire));
        runtime.close().await;
    }

    #[tokio::test]
    async fn source_snapshots_disappear_on_disconnect_and_stall_and_return_on_reconnect() {
        let runtime = Runtime::new(
            Arc::new(AsyncMutex::new(MediaCapabilities::default())),
            "127.0.0.1:0".into(),
        );
        let mut workspace = Workspace::default();
        workspace.add_source();
        let input = Arc::new(Input::new(workspace.sources[0].clone()));
        runtime
            .inputs
            .lock()
            .unwrap()
            .insert(input.config.id, input.clone());
        let snapshot = || {
            source_preview(
                State(runtime.clone()),
                Path(input.config.id),
                Query(HashMap::new()),
            )
        };
        let image = Arc::new(image::RgbImage::new(16, 16));
        *input.frame.write().unwrap() = Some(crate::ingest::VideoFrame {
            pts: None,
            generation: 0,
            received: std::time::Instant::now(),
            image: image.clone(),
        });
        assert_eq!(snapshot().await.status(), StatusCode::NOT_FOUND);
        input.connected.store(true, Ordering::Release);
        let response = snapshot().await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-frame-width"], "16");
        assert_eq!(response.headers()["x-frame-height"], "16");
        input.frame.write().unwrap().as_mut().unwrap().received =
            std::time::Instant::now() - std::time::Duration::from_secs(3);
        assert_eq!(snapshot().await.status(), StatusCode::NOT_FOUND);
        input.frame.write().unwrap().as_mut().unwrap().received = std::time::Instant::now();
        assert_eq!(snapshot().await.status(), StatusCode::OK);
        input.connected.store(false, Ordering::Release);
        assert_eq!(snapshot().await.status(), StatusCode::NOT_FOUND);
    }
    #[test]
    fn source_registration_rejects_shared_tokens_and_non_rtmp_urls() {
        let mut w = Workspace::default();
        w.add_source();
        w.add_source();
        w.sources[1].key = w.sources[0].key.clone();
        assert!(validate(&w).is_err());
        w.sources[1].key = acheflow_media_api::workspace::new_token();
        assert!(validate(&w).is_ok());
        w.sources[0].url = "file:///etc/passwd".into();
        assert!(validate(&w).is_err());
    }
}
