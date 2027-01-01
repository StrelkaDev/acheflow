use crate::{
    av_sync::{FormatSync, Presentation, VideoHistory},
    ingest::Input,
    live::RuntimeState,
    media_monitor::RenderMonitor,
};
use acheflow_media_api::{
    MediaCapabilities,
    live::{FormatStatus, OutputPreviewProfile, OutputState, OutputStatus},
    workspace::{Orientation, Output, Scene, Workspace},
};
use image::RgbImage;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

/// Only the inputs bound to this revision are retained by a catalog job.
pub(crate) struct PinnedProject {
    pub workspace: Workspace,
    pub inputs: HashMap<u32, Arc<Input>>,
}

#[derive(Clone)]
pub(crate) struct RenderSource {
    runtime: RuntimeState,
    pinned: Option<Arc<PinnedProject>>,
}

impl RenderSource {
    pub(crate) fn workspace(&self) -> Option<Workspace> {
        match &self.pinned {
            Some(project) => Some(project.workspace.clone()),
            None => self.runtime.workspace.read().unwrap().clone(),
        }
    }

    pub(crate) fn inputs(&self) -> HashMap<u32, Arc<Input>> {
        match &self.pinned {
            Some(project) => project.inputs.clone(),
            None => self.runtime.inputs.lock().unwrap().clone(),
        }
    }
}

pub struct RunningFormat {
    _reservation: crate::media_capacity::Reservation<'static>,
    pub(crate) pinned: Option<Arc<PinnedProject>>,
    pub orientation: Orientation,
    pub(crate) workspace_id: String,
    pub(crate) project_id: acheflow_media_api::server_workspace::ProjectId,
    pub(crate) run_id: String,
    pub cancel: CancellationToken,
    pub frame: watch::Receiver<Arc<RgbImage>>,
    pub frames: Arc<AtomicU64>,
    pub outputs: Vec<Arc<Mutex<OutputStatus>>>,
    pub(crate) preview_cache: Arc<tokio::sync::Mutex<crate::live::PreviewCache>>,
    encoded_previews: crate::encoded_preview::EncodedPreviews,
    output_workers: Vec<OutputWorker>,
    encoder_frame: watch::Receiver<crate::output::RenderedVideo>,
    pub(crate) spec: crate::output::VideoSpec,
    audio_buses: Arc<Mutex<Vec<acheflow_media_api::audio::AudioBusStatus>>>,
    pub(crate) bus_monitors: Arc<crate::audio_monitor::BusMonitors>,
    sync: Arc<FormatSync>,
    render: Arc<Mutex<RenderMonitor>>,
    tasks: Vec<JoinHandle<()>>,
    started: Instant,
    renderer: String,
    error: Arc<Mutex<Option<String>>>,
}
struct OutputWorker {
    generation: Option<String>,
    index: usize,
    config: Output,
    audio: broadcast::Sender<Arc<crate::audio_mixer::PcmBlock>>,
    status: Arc<Mutex<OutputStatus>>,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}
impl OutputWorker {
    async fn stop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.as_mut()
            && tokio::time::timeout(Duration::from_secs(3), &mut *task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }
        self.task = None;
        self.generation = None;
        crate::output::mark_stopped(&mut self.status.lock().unwrap());
    }

    async fn start(
        &mut self,
        format_cancel: &CancellationToken,
        spec: &crate::output::VideoSpec,
        frame: &watch::Receiver<crate::output::RenderedVideo>,
        capabilities: &MediaCapabilities,
        restart: bool,
        configured: &Output,
    ) -> Result<(), String> {
        if !restart
            && matches!(
                self.status.lock().unwrap().state,
                OutputState::Starting | OutputState::Streaming
            )
        {
            return Ok(());
        }
        if let Err(error) = crate::live::validate_destination(configured, capabilities)
            .and_then(|()| crate::output::validate_video_config(configured, spec.fps, capabilities))
        {
            let mut status = self.status.lock().unwrap();
            if !matches!(status.state, OutputState::Starting | OutputState::Streaming) {
                status.state = OutputState::Failed;
            }
            status.error = Some(error.clone());
            return Err(error);
        }
        self.stop().await;
        self.generation = Some(acheflow_media_api::workspace::new_token());
        self.config.clone_from(configured);
        {
            let mut status = self.status.lock().unwrap();
            status.protocol = configured.protocol;
            status.state = OutputState::Starting;
            status.reconnect_attempt = None;
            status.error = None;
            status.frames = 0;
            status.encoding_fps = None;
            status.realtime_speed = None;
            status.track_timing = None;
            status.sent_bytes = 0;
            status.bitrate_kbps = 0.;
            status.repeated_video_frames = 0;
            status.inserted_audio_blocks = 0;
            status.reconnects = 0;
            status.encoder = None;
            status.hardware = false;
        }
        self.cancel = format_cancel.child_token();
        let result = crate::output::start(
            self.config.clone(),
            spec.clone(),
            capabilities,
            frame.clone(),
            self.audio.clone(),
            self.status.clone(),
            self.cancel.clone(),
        )
        .await;
        match result {
            Ok(task) => {
                self.task = Some(task);
                Ok(())
            }
            Err(error) => {
                let mut status = self.status.lock().unwrap();
                status.state = OutputState::Failed;
                status.error = Some(error.clone());
                Err(error)
            }
        }
    }
}

impl RunningFormat {
    pub(crate) fn jobs(&self, jobs: &mut Vec<crate::access::jobs::Job>) {
        use crate::access::jobs::Job;
        let orientation = self.orientation.label().to_ascii_lowercase();
        let state = if self.error.lock().unwrap().is_some() {
            "failed"
        } else if self.frames.load(Ordering::Relaxed) == 0 {
            "starting"
        } else {
            "running"
        };
        jobs.push(Job::new(
            format!("render/{orientation}"),
            self.run_id.clone(),
            state.into(),
        ));
        for worker in &self.output_workers {
            if let Some(generation) = &worker.generation {
                jobs.push(Job::new(
                    format!("publish/{orientation}/{}", worker.index),
                    generation.clone(),
                    format!("{:?}", worker.status.lock().unwrap().state).to_ascii_lowercase(),
                ));
            }
        }
    }

    pub(crate) async fn stop_output(&mut self, index: usize) -> Result<(), String> {
        let worker = self
            .output_workers
            .iter_mut()
            .find(|worker| worker.index == index)
            .ok_or("This destination is unavailable or disabled")?;
        worker.stop().await;
        Ok(())
    }

    pub fn has_output(&self, index: usize) -> bool {
        self.output_workers
            .iter()
            .any(|worker| worker.index == index)
    }

    pub(crate) fn encoded_view(
        &mut self,
        index: usize,
        output: acheflow_media_api::workspace::Output,
        capabilities: &MediaCapabilities,
    ) -> Result<Arc<crate::encoded_preview::EncodedView>, axum::http::StatusCode> {
        self.encoded_previews.view(
            index,
            output,
            crate::encoded_preview::PreviewSource {
                spec: self.spec.clone(),
                frames: self.frame.clone(),
                cancel: self.cancel.clone(),
            },
            capabilities,
        )
    }

    pub(crate) fn invalidate_output_preview(&mut self, index: usize) {
        self.encoded_previews.invalidate(index);
    }

    pub async fn restart_output(
        &mut self,
        index: usize,
        configured: &Output,
        capabilities: &MediaCapabilities,
    ) -> Result<(), String> {
        let worker = self
            .output_workers
            .iter_mut()
            .find(|worker| worker.index == index)
            .ok_or("This destination is unavailable or disabled")?;
        worker
            .start(
                &self.cancel,
                &self.spec,
                &self.encoder_frame,
                capabilities,
                true,
                configured,
            )
            .await
    }

    pub async fn run_outputs(
        &mut self,
        index: Option<usize>,
        configured: &[Output],
        capabilities: &MediaCapabilities,
        restart: bool,
    ) -> Vec<Result<(), String>> {
        let cancel = &self.cancel;
        let spec = &self.spec;
        let frame = &self.encoder_frame;
        futures_util::future::join_all(
            self.output_workers
                .iter_mut()
                .filter(|worker| index.is_none_or(|index| index == worker.index))
                .filter_map(|worker| configured.get(worker.index).map(|output| (worker, output)))
                .map(|(worker, output)| {
                    worker.start(cancel, spec, frame, capabilities, restart, output)
                }),
        )
        .await
    }

    pub(crate) fn meters(&self, meters: &mut Vec<acheflow_media_api::live::MeterReading>) {
        use acheflow_media_api::live::{MeterReading, MeterTarget};
        meters.extend(
            self.audio_buses
                .lock()
                .unwrap()
                .iter()
                .map(|bus| MeterReading {
                    target: MeterTarget::Bus {
                        orientation: self.orientation,
                        scene_id: bus.scene_id,
                        bus_id: bus.bus_id,
                    },
                    meter: bus.meter.clone(),
                }),
        );
        meters.extend(self.output_workers.iter().filter_map(|worker| {
            let status = worker.status.lock().unwrap();
            status.audio_bus.map(|_| MeterReading {
                target: MeterTarget::Output {
                    orientation: self.orientation,
                    index: worker.index,
                },
                meter: status.audio_meter.clone(),
            })
        }));
    }

    pub(crate) fn render_telemetry(&self) -> acheflow_media_api::live::RenderTelemetry {
        let (at, load) = self
            .render
            .lock()
            .unwrap()
            .snapshot(Instant::now(), self.spec.fps);
        acheflow_media_api::live::RenderTelemetry {
            orientation: self.orientation,
            time_seconds: at.duration_since(self.started).as_secs_f64(),
            load,
        }
    }

    pub fn status(&self, scene: Option<&Scene>, configured: &[Output]) -> FormatStatus {
        FormatStatus {
            applied_scene: scene.map(|scene| acheflow_media_api::live::AppliedScene {
                id: scene.id,
                name: scene.name.clone(),
            }),
            audio_buses: self.audio_buses.lock().unwrap().clone(),
            audio_sync: self.sync.audio.lock().unwrap().clone(),
            render_load: self
                .render
                .lock()
                .unwrap()
                .status(Instant::now(), self.spec.fps),
            time_seconds: self.started.elapsed().as_secs_f64(),
            renderer: Some(self.renderer.clone()),
            error: self.error.lock().unwrap().clone(),
            orientation: self.orientation,
            frames: self.frames.load(Ordering::Relaxed),
            preview_profiles: configured
                .iter()
                .enumerate()
                .map(|(index, output)| OutputPreviewProfile {
                    index,
                    protocol: output.protocol,
                    name: output.name.clone(),
                    resolution: output.resolution.clone(),
                    codec: output.codec.clone(),
                    bitrate_kbps: output.bitrate_kbps,
                    audio_bitrate_kbps: output.audio_bitrate_kbps,
                    bitrate_mode: output.bitrate_mode,
                    fps: self.spec.fps,
                })
                .collect(),
            outputs: self
                .output_workers
                .iter()
                .map(|worker| {
                    let mut status = worker.status.lock().unwrap().clone();
                    if let Some(saved) = configured.get(worker.index) {
                        status.name.clone_from(&saved.name);
                        status.restart_required =
                            matches!(status.state, OutputState::Starting | OutputState::Streaming)
                                && !saved.same_encoder_config(&worker.config);
                    }
                    status
                })
                .collect(),
        }
    }
    pub async fn join(mut self) {
        for worker in &mut self.output_workers {
            worker.stop().await;
        }
        for mut task in self.tasks {
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
    }
}

pub async fn start(
    runtime: RuntimeState,
    orientation: Orientation,
    capabilities: &MediaCapabilities,
    preview_only: bool,
) -> Result<RunningFormat, String> {
    start_with_source(runtime, orientation, capabilities, preview_only, None).await
}

pub(crate) async fn start_with_source(
    runtime: RuntimeState,
    orientation: Orientation,
    capabilities: &MediaCapabilities,
    preview_only: bool,
    pinned: Option<Arc<PinnedProject>>,
) -> Result<RunningFormat, String> {
    let source = RenderSource {
        runtime: runtime.clone(),
        pinned: pinned.clone(),
    };
    let workspace = source.workspace().ok_or("No workspace configured")?;
    let stream = workspace.stream(orientation).clone();
    let cancel = runtime.shutdown.child_token();
    let reservation = crate::media_capacity::Demand::render(&stream.base, stream.fps).reserve()?;
    let (video_tx, video_rx) = watch::channel(Arc::new(RgbImage::new(
        stream.base.width,
        stream.base.height,
    )));
    let (encoder_tx, encoder_frame) = watch::channel(crate::output::RenderedVideo {
        image: video_rx.borrow().clone(),
        rendered_at: Instant::now(),
    });
    let audio_buses = Arc::new(Mutex::new(vec![]));
    let frames = Arc::new(AtomicU64::new(0));
    let video_source = source.clone();
    let video_cancel = cancel.clone();
    let video_frames = frames.clone();
    let fps = stream.fps;
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let error = Arc::new(Mutex::new(None));
    let video_error = error.clone();
    let sync = Arc::new(FormatSync::default());
    let video_sync = sync.clone();
    let render = Arc::new(Mutex::new(RenderMonitor::default()));
    let video_render = render.clone();
    let started = Instant::now();
    let visual_epoch_ms = crate::control::now_ms();
    let size = stream.base.clone();
    let video = tokio::task::spawn_blocking(move || {
        let mut renderer = match acheflow_composition::headless::Headless::new(size) {
            Ok(renderer) => renderer,
            Err(error) => {
                let _ = ready_tx.send(Err(error));
                return;
            }
        };
        let _ = ready_tx.send(Ok(renderer.backend()));
        let period = Duration::from_secs_f64(1. / fps as f64);
        let mut deadline = Instant::now();
        let mut next_profile = deadline;
        let mut last_profile_scene = None;
        let mut history = VideoHistory::default();
        let mut visual_inputs = acheflow_composition::visual_inputs::VisualInputRenderer::default();
        while !video_cancel.is_cancelled() {
            let render_start = Instant::now();
            let workspace = video_source.workspace();
            if let Some(workspace) = workspace {
                let inputs = video_source.inputs();
                let (mut frame, mut presented) = gpu_frame(
                    &workspace,
                    orientation,
                    &inputs,
                    started.elapsed().as_secs_f64(),
                    &mut history,
                );
                visual_inputs.update_arcade(
                    &workspace.sources,
                    frame.scene.layers.iter().map(|layer| layer.source_id),
                    &mut frame.inputs,
                    frame.time,
                );
                visual_inputs.update(
                    &workspace.sources,
                    &mut frame.inputs,
                    frame.time,
                    |source_id, track_id| {
                        let input = inputs.get(&source_id)?;
                        if !input.connected.load(Ordering::Acquire) {
                            return None;
                        }
                        let tracks = input.audio_tracks.lock().unwrap();
                        let status = tracks.get(&track_id)?.status();
                        status
                            .active
                            .then(|| status.meter.peak.into_iter().fold(0., f32::max))
                    },
                );
                frame.epoch_ms = visual_epoch_ms;
                if let Some(services) = video_source
                    .runtime
                    .visual_services
                    .read()
                    .unwrap()
                    .as_ref()
                {
                    frame.source_documents = services.lock().unwrap().visual_documents(
                        &workspace,
                        visual_epoch_ms.saturating_add((frame.time * 1000.) as u64),
                    );
                }
                let sample_profile =
                    render_start >= next_profile || last_profile_scene != Some(frame.scene.id);
                let result = renderer.render_profiled(&frame, sample_profile);
                let shown = Instant::now();
                let mut monitor = video_render.lock().unwrap();
                monitor.record(shown, shown.duration_since(render_start), result.is_ok());
                if sample_profile {
                    monitor.record_gpu_profile(
                        result
                            .as_ref()
                            .ok()
                            .and_then(|(_, timings)| timings.clone()),
                    );
                    next_profile = shown + Duration::from_secs(1);
                    last_profile_scene = Some(frame.scene.id);
                }
                drop(monitor);
                match result {
                    Ok((image, _)) => {
                        let image = Arc::new(image);
                        #[cfg(test)]
                        crate::av_timing_tests::trace_image(
                            "compositor",
                            orientation,
                            shown,
                            presented.get(&1).and_then(|source| source.pts),
                            &image,
                        );
                        video_tx.send_replace(image.clone());
                        encoder_tx.send_replace(crate::output::RenderedVideo {
                            image,
                            rendered_at: shown,
                        });
                        for timing in presented.values_mut() {
                            timing.shown = shown;
                        }
                        *video_sync.presented.lock().unwrap() = presented;
                        video_frames.fetch_add(1, Ordering::Relaxed);
                        *video_error.lock().unwrap() = None;
                    }
                    Err(error) => {
                        *video_sync.presented.lock().unwrap() = HashMap::new();
                        *video_error.lock().unwrap() = Some(error);
                    }
                }
            }
            deadline += period;
            if let Some(delay) = deadline.checked_duration_since(Instant::now()) {
                std::thread::sleep(delay);
            } else {
                deadline = Instant::now();
            }
        }
    });
    let renderer = match tokio::time::timeout(Duration::from_secs(30), ready_rx).await {
        Ok(Ok(Ok(backend))) => backend,
        result => {
            cancel.cancel();
            let error = match result {
                Ok(Ok(Err(error))) => error,
                _ => "GPU compositor did not initialize".into(),
            };
            return Err(error);
        }
    };
    let mut running = RunningFormat {
        _reservation: reservation,
        pinned,
        orientation,
        workspace_id: workspace.id,
        project_id: workspace.project_id,
        run_id: acheflow_media_api::workspace::new_token(),
        cancel,
        frame: video_rx,
        encoder_frame,
        frames,
        outputs: vec![],
        output_workers: vec![],
        preview_cache: Default::default(),
        encoded_previews: Default::default(),
        spec: crate::output::VideoSpec {
            base: stream.base.clone(),
            fps,
            #[cfg(test)]
            orientation,
        },
        audio_buses: audio_buses.clone(),
        bus_monitors: Default::default(),
        sync: sync.clone(),
        render,
        tasks: vec![video],
        started,
        renderer,
        error,
    };
    let mut destinations = vec![];
    for (index, output) in stream
        .outputs
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, o)| o.enabled)
    {
        let (audio_tx, _) = broadcast::channel(8);
        let status = Arc::new(Mutex::new(OutputStatus {
            protocol: output.protocol,
            index,
            sent_bytes: 0,
            bitrate_kbps: 0.,
            name: output.name.clone(),
            encoder: None,
            hardware: false,
            audio_scene: None,
            audio_bus: None,
            audio_meter: Default::default(),
            state: OutputState::Stopped,
            restart_required: false,
            reconnect_attempt: None,
            repeated_video_frames: 0,
            inserted_audio_blocks: 0,
            reconnects: 0,
            frames: 0,
            encoding_fps: None,
            realtime_speed: None,
            track_timing: None,
            error: None,
        }));
        destinations.push(crate::audio_mixer::Destination {
            index,
            sender: audio_tx.clone(),
            status: status.clone(),
        });
        running.outputs.push(status.clone());
        running.output_workers.push(OutputWorker {
            generation: None,
            index,
            config: output,
            audio: audio_tx,
            status,
            cancel: running.cancel.child_token(),
            task: None,
        });
    }
    if !preview_only
        && let Some(error) = running
            .run_outputs(None, &stream.outputs, capabilities, false)
            .await
            .into_iter()
            .find_map(Result::err)
    {
        running.cancel.cancel();
        running.join().await;
        return Err(error);
    }
    running.tasks.push(tokio::spawn(crate::audio_mixer::run(
        crate::audio_mixer::MixClock {
            epoch: started,
            sync,
        },
        source,
        orientation,
        destinations,
        audio_buses,
        running.bus_monitors.clone(),
        running.cancel.clone(),
    )));
    Ok(running)
}

fn gpu_frame(
    workspace: &acheflow_media_api::workspace::Workspace,
    orientation: Orientation,
    inputs: &HashMap<u32, Arc<Input>>,
    time: f64,
    history: &mut VideoHistory,
) -> (
    acheflow_composition::gpu::SceneFrame,
    HashMap<u32, Presentation>,
) {
    use acheflow_composition::gpu::{SceneFrame, SourceFrame};
    let scene = workspace
        .scenes
        .iter()
        .find(|s| Some(s.id) == workspace.active(orientation))
        .cloned()
        .unwrap_or(Scene {
            id: 0,
            name: "Empty".into(),
            orientation,
            layers: vec![],
            audio: Default::default(),
            spatial: None,
        });
    let now = Instant::now();
    history.retain(|id| {
        scene.audio.video_delay_ms(id) > 0
            && inputs
                .get(&id)
                .is_some_and(|input| input.connected.load(Ordering::Acquire))
    });
    let mut timing = HashMap::new();
    let sources = inputs
        .iter()
        .filter_map(|(&id, input)| {
            if !input.connected.load(Ordering::Acquire) {
                return None;
            }
            let frame = input.frame.read().unwrap().clone()?;
            if frame.generation != input.generation.load(Ordering::Acquire)
                || now.saturating_duration_since(frame.received) >= Duration::from_secs(2)
            {
                return None;
            }
            let (frame, presented) = history.select(id, frame, scene.audio.video_delay_ms(id), now);
            // Expose timing only for sources that enter this scene.
            if scene.visual_layers().any(|layer| layer.source_id == id) {
                timing.insert(id, presented);
            }
            Some((
                id,
                SourceFrame {
                    alpha: None,
                    size: acheflow_media_api::workspace::Resolution {
                        width: frame.image.width(),
                        height: frame.image.height(),
                    },
                    image: frame.image,
                },
            ))
        })
        .collect();
    (
        SceneFrame {
            source_documents: Default::default(),
            epoch_ms: 0,
            scene,
            size: workspace.stream(orientation).base.clone(),
            time,
            inputs: sources,
        },
        timing,
    )
}

#[cfg(test)]
#[derive(Default)]
struct Renderer {
    scene: Option<Scene>,
    sources: Vec<Option<Arc<RgbImage>>>,
    resized: Vec<Option<Arc<image::RgbaImage>>>,
    image: Option<Arc<RgbImage>>,
}

#[cfg(test)]
impl Renderer {
    fn render(
        &mut self,
        width: u32,
        height: u32,
        scene: Option<&Scene>,
        inputs: &HashMap<u32, Arc<Input>>,
    ) -> Arc<RgbImage> {
        let layers = scene.map(|s| s.layers.as_slice()).unwrap_or_default();
        let sources: Vec<_> = layers
            .iter()
            .map(|layer| {
                inputs
                    .get(&layer.source_id)
                    .filter(|i| i.connected.load(Ordering::Relaxed))
                    .and_then(|input| {
                        input
                            .frame
                            .read()
                            .unwrap()
                            .as_ref()
                            .filter(|f| f.received.elapsed() < Duration::from_secs(2))
                            .map(|f| f.image.clone())
                    })
            })
            .collect();
        let same_scene = self.scene.as_ref() == scene;
        let same_sources = self.sources.len() == sources.len()
            && self
                .sources
                .iter()
                .zip(&sources)
                .all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                });
        if same_scene
            && same_sources
            && let Some(image) = self
                .image
                .as_ref()
                .filter(|i| i.width() == width && i.height() == height)
        {
            return image.clone();
        }
        if !same_scene {
            self.resized.clear();
        }
        self.resized.resize_with(layers.len(), || None);
        let mut image = RgbImage::new(width, height);
        for (index, (layer, source)) in layers.iter().zip(&sources).enumerate() {
            let Some(source) = source else {
                self.resized[index] = None;
                continue;
            };
            let unchanged = self
                .sources
                .get(index)
                .and_then(Option::as_ref)
                .is_some_and(|old| Arc::ptr_eq(old, source));
            let resized = if same_scene && unchanged {
                self.resized[index].clone()
            } else {
                None
            }
            .unwrap_or_else(|| {
                let size = &acheflow_media_api::workspace::Resolution {
                    width: source.width(),
                    height: source.height(),
                };
                let prepared =
                    acheflow_composition::prepare_source(source, size, layer.crop, &layer.effects);
                if prepared.width() == layer.width && prepared.height() == layer.height {
                    Arc::new(prepared)
                } else {
                    Arc::new(image::imageops::resize(
                        &prepared,
                        layer.width,
                        layer.height,
                        image::imageops::FilterType::Triangle,
                    ))
                }
            });
            acheflow_composition::composite(&mut image, &resized, layer.x, layer.y);
            self.resized[index] = Some(resized);
        }
        self.scene = scene.cloned();
        self.sources = sources;
        let image = Arc::new(image);
        self.image = Some(image.clone());
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_media_api::workspace::{Layer, Workspace};
    #[test]
    fn gpu_scene_uses_native_frame_dimensions_instead_of_offline_preview() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene, 1);
        let input = Arc::new(Input::new(workspace.sources[0].clone()));
        input.connected.store(true, Ordering::Relaxed);
        *input.metadata.lock().unwrap() = (Some(320), Some(180), Some(30.));
        let image = Arc::new(RgbImage::from_pixel(160, 90, image::Rgb([255, 0, 0])));
        *input.frame.write().unwrap() = Some(crate::ingest::VideoFrame {
            pts: None,
            generation: 0,
            received: Instant::now(),
            image: image.clone(),
        });
        let inputs = HashMap::from([(1, input.clone())]);
        let (frame, _) = gpu_frame(
            &workspace,
            Orientation::Horizontal,
            &inputs,
            0.,
            &mut VideoHistory::default(),
        );
        assert_eq!(
            frame.inputs[&1].size,
            acheflow_media_api::workspace::Resolution {
                width: 160,
                height: 90
            }
        );
        assert!(Arc::ptr_eq(&frame.inputs[&1].image, &image));
        assert_eq!(
            (input.status().width, input.status().height),
            (Some(160), Some(90))
        );
    }
    #[test]
    fn scene_edits_invalidate_cached_crop_effects_and_layer_order() {
        use acheflow_media_api::workspace::{EffectKind, LayerEffect, Resolution, SourceCrop};
        let mut w = Workspace::default();
        w.add_source();
        w.add_source();
        let mut inputs = HashMap::new();
        for source in &mut w.sources {
            source.resolution = Resolution {
                width: 16,
                height: 16,
            };
            let input = Arc::new(Input::new(source.clone()));
            input.connected.store(true, Ordering::Relaxed);
            let image = if source.id == 1 {
                RgbImage::from_pixel(16, 16, image::Rgb([255, 0, 0]))
            } else {
                RgbImage::from_fn(16, 16, |x, _| {
                    if x < 8 {
                        image::Rgb([0, 255, 0])
                    } else {
                        image::Rgb([0, 0, 255])
                    }
                })
            };
            *input.frame.write().unwrap() = Some(crate::ingest::VideoFrame {
                pts: None,
                generation: 0,
                received: Instant::now(),
                image: Arc::new(image),
            });
            inputs.insert(source.id, input);
        }
        let id = w.add_scene(Orientation::Horizontal);
        w.add_layer(id, 1);
        w.add_layer(id, 2);
        for l in &mut w.scenes[0].layers {
            l.width = 16;
            l.height = 16;
        }
        let mut renderer = Renderer::default();
        assert_eq!(
            renderer
                .render(16, 16, Some(&w.scenes[0]), &inputs)
                .get_pixel(0, 0)
                .0,
            [0, 255, 0]
        );
        w.scenes[0].layers[1].crop = SourceCrop {
            left: 8,
            ..Default::default()
        };
        assert_eq!(
            renderer
                .render(16, 16, Some(&w.scenes[0]), &inputs)
                .get_pixel(0, 0)
                .0,
            [0, 0, 255]
        );
        w.scenes[0].layers[1].effects.push(LayerEffect {
            amount: 50,
            ..LayerEffect::new(EffectKind::Opacity)
        });
        let blended = renderer.render(16, 16, Some(&w.scenes[0]), &inputs);
        assert_eq!(blended.get_pixel(0, 0).0, [127, 0, 128]);
        w.move_layer(id, 0, 1);
        assert_eq!(
            renderer
                .render(16, 16, Some(&w.scenes[0]), &inputs)
                .get_pixel(0, 0)
                .0,
            [255, 0, 0]
        );
    }
    #[test]
    fn live_geometry_repositions_pixels_without_restarting_the_renderer() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        let input = Arc::new(Input::new(workspace.sources[0].clone()));
        input.connected.store(true, Ordering::Relaxed);
        *input.frame.write().unwrap() = Some(crate::ingest::VideoFrame {
            pts: None,
            generation: 0,
            received: Instant::now(),
            image: Arc::new(RgbImage::from_pixel(16, 16, image::Rgb([255, 0, 0]))),
        });
        let inputs = HashMap::from([(1, input)]);
        let mut scene = Scene {
            id: 1,
            name: "Test".into(),
            audio: Default::default(),
            spatial: None,
            orientation: Orientation::Horizontal,
            layers: vec![Layer {
                source_id: 1,
                x: 0,
                y: 0,
                width: 16,
                height: 16,
                ..Layer::default()
            }],
        };
        let mut renderer = Renderer::default();
        let first = renderer.render(32, 16, Some(&scene), &inputs);
        assert_eq!(first.get_pixel(0, 0).0, [255, 0, 0]);
        assert_eq!(first.get_pixel(20, 0).0, [0, 0, 0]);
        scene.layers[0].x = 16;
        let second = renderer.render(32, 16, Some(&scene), &inputs);
        assert_eq!(second.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(second.get_pixel(20, 0).0, [255, 0, 0]);
    }
}
