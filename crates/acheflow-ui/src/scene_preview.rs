use crate::localization::tr;
use crate::{
    live_client::LiveClient,
    project::{Layer, Orientation, Scene as SceneConfig, Workspace},
};
use acheflow_composition::gpu::{GpuScene, LayerBox, SceneFrame, SourceFrame};
use acheflow_media_api::spatial::Camera;
use anyrender::{PaintScene, RenderContext, Scene};
use blitz_dom::{Widget, node::ComputedStyles};
use dioxus_native::{CustomWidgetAttr, prelude::*};
use peniko::kurbo::Affine;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};
use web_time::Instant;

fn rendered_layers(scene: &SceneConfig) -> impl Iterator<Item = &Layer> {
    use acheflow_media_api::spatial::ObjectKind;
    scene
        .layers
        .iter()
        .filter(|_| scene.spatial.is_none())
        .chain(
            scene
                .spatial
                .iter()
                .flat_map(|spatial| &spatial.objects)
                .filter(|object| object.visible)
                .flat_map(|object| match &object.kind {
                    ObjectKind::Viewport { primary: true, .. } => scene.layers.as_slice(),
                    ObjectKind::Viewport { layers, .. } => layers.as_slice(),
                    _ => &[],
                }),
        )
}

/// Whether the visible scene editor needs source meters for an indicator.
#[derive(Clone, Copy)]
pub(crate) struct IndicatorTelemetry(pub Signal<bool>);

pub(crate) fn scene_has_audio_indicator(workspace: &Workspace, scene: &SceneConfig) -> bool {
    rendered_layers(scene).any(|layer| {
        workspace.sources.iter().any(|source| {
            source.id == layer.source_id
                && matches!(
                    source.kind,
                    acheflow_media_api::visual::SourceKind::AudioIndicator(_)
                )
        })
    })
}

pub(crate) fn draft_capture_sources(workspace: &Workspace, scene: &SceneConfig) -> BTreeSet<u32> {
    let visible = rendered_layers(scene)
        .map(|layer| layer.source_id)
        .collect::<BTreeSet<_>>();
    let mut routed = scene
        .audio
        .strips
        .iter()
        .filter(|strip| strip.sends.values().any(|gain| *gain != 0))
        .map(|strip| strip.source_id)
        .collect::<BTreeSet<_>>();
    for source in &workspace.sources {
        if visible.contains(&source.id)
            && let acheflow_media_api::visual::SourceKind::AudioIndicator(config) = &source.kind
            && let Some(audio_id) = config.audio_source_id
        {
            routed.insert(audio_id);
        }
    }
    workspace
        .sources
        .iter()
        .filter_map(|source| {
            ((source.kind.is_video_input() && visible.contains(&source.id))
                || (source.kind.has_audio_input() && routed.contains(&source.id)))
            .then_some(source.id)
        })
        .collect()
}

struct Snapshot {
    visual_epoch_ms: u64,
    live_clock: bool,
    owner: String,
    server: String,
    frame: Option<SceneFrame>,
    patterns: HashMap<u32, SourceFrame>,
    visual_inputs: acheflow_composition::visual_inputs::VisualInputRenderer,
    anchor: Instant,
    boxes: Vec<LayerBox>,
    error: Option<String>,
    revision: u64,
    editor: Option<crate::spatial_view::EditorView>,
    camera_zoom: Option<u16>,
}
type Shared = Arc<Mutex<Snapshot>>;

#[derive(Clone, PartialEq)]
pub(crate) struct CameraPreviewView {
    pub camera: Camera,
    pub zoom: u16,
}

#[component]
pub fn ScenePreview(
    project: Signal<Workspace>,
    scene_id: u32,
    orientation: Orientation,
    mut diagnostic: Signal<Option<String>>,
    #[props(default = false)] placeholders: bool,
    #[props(default)] metrics: Option<Signal<Vec<LayerBox>>>,
    #[props(default = false)] viewport_content: bool,
    #[props(default)] editor: Option<Signal<crate::spatial_view::EditorView>>,
    #[props(default)] camera_preview: Option<CameraPreviewView>,
) -> Element {
    let client = use_context::<LiveClient>();
    let control = use_context::<crate::control_client::ControlClient>();
    let chat_preview = try_consume_context::<crate::visual_sources::ChatPreview>();
    let preview_preferences = try_consume_context::<Signal<crate::workspaces::Catalog>>();
    let visual_epoch_ms = use_hook(visual_now_ms);
    let start = use_hook(Instant::now);
    let monitor_clock = try_consume_context::<crate::audio_monitor::PreviewClock>();
    let shared: Shared = use_hook(|| {
        Arc::new(Mutex::new(Snapshot {
            visual_epoch_ms,
            live_clock: false,
            owner: String::new(),
            server: String::new(),
            frame: None,
            patterns: HashMap::new(),
            visual_inputs: Default::default(),
            anchor: Instant::now(),
            boxes: vec![],
            error: None,
            revision: 0,
            editor: None,
            camera_zoom: None,
        }))
    });
    let mut version = use_signal(|| 0u64);
    let widget_shared = shared.clone();
    let widget = use_hook(move || {
        CustomWidgetAttr::new(SceneWidget {
            shared: widget_shared,
            gpu: None,
            handle: None,
            spatial: None,
            spatial_resource: None,
            painted: 0,
        })
    });
    let config_shared = shared.clone();
    use_effect(use_reactive!(|camera_preview,
                              viewport_content,
                              placeholders| {
        let workspace = project.read();
        let Some(scene) = workspace.scenes.iter().find(|s| s.id == scene_id) else {
            return;
        };
        let status = client.status.read();
        let live_time = status
            .as_ref()
            .filter(|s| s.workspace_id.as_deref() == Some(workspace.id.as_str()))
            .and_then(|s| s.formats.iter().find(|f| f.orientation == orientation))
            .map(|f| f.time_seconds);
        let time = live_time.unwrap_or_else(|| start.elapsed().as_secs_f64());
        let mut state = config_shared.lock().unwrap();
        if state.owner != workspace.id || state.server != workspace.server_url {
            state.frame = None;
            state.live_clock = !live_time.is_some();
            state.owner = workspace.id.clone();
            state.server = workspace.server_url.clone();
            state.boxes.clear();
            state.patterns.clear();
            state.visual_inputs = Default::default();
        }
        if state.live_clock != live_time.is_some() {
            state.visual_epoch_ms = if live_time.is_some() {
                visual_now_ms().saturating_sub((time * 1000.) as u64)
            } else {
                visual_epoch_ms
            };
            state.live_clock = live_time.is_some();
        }
        let frame_epoch_ms = state.visual_epoch_ms;
        let mut inputs = state
            .frame
            .as_ref()
            .map(|f| f.inputs.clone())
            .unwrap_or_default();
        // Discard old placeholders when changing preview mode or source size.
        inputs.retain(|id, input| {
            state
                .patterns
                .get(id)
                .is_none_or(|pattern| !Arc::ptr_eq(&input.image, &pattern.image))
        });
        if placeholders {
            for source in workspace.sources.iter().filter(|s| s.kind.is_video_input()) {
                let size = source
                    .camera_mode_resolution()
                    .unwrap_or_else(|| source.resolution.clone());
                if state
                    .patterns
                    .get(&source.id)
                    .is_none_or(|p| p.size != size)
                {
                    state
                        .patterns
                        .insert(source.id, SourceFrame::test_pattern(&size));
                }
            }
            state.patterns.retain(|id, _| {
                workspace
                    .sources
                    .iter()
                    .any(|s| s.kind.is_video_input() && s.id == *id)
            });
            for (id, pattern) in &state.patterns {
                inputs.entry(*id).or_insert_with(|| pattern.clone());
            }
        } else {
            state.patterns.clear();
        }
        let mut contents = scene.clone();
        if viewport_content {
            contents.spatial = None;
        }
        if let (Some(spatial), Some(preview)) = (&mut contents.spatial, &camera_preview) {
            spatial.camera = preview.camera.clone();
        }
        state.editor = editor.map(|view| view.read().clone());
        state.camera_zoom = camera_preview.map(|preview| preview.zoom);
        state.frame = Some(SceneFrame {
            source_documents: {
                let snapshot = control.state.read();
                let snapshot = snapshot
                    .as_ref()
                    .filter(|s| s.workspace_id.as_deref() == Some(workspace.id.as_str()));
                let now = frame_epoch_ms.saturating_add((time * 1000.) as u64);
                let mut documents = acheflow_media_api::visual::source_documents(
                    &workspace.sources,
                    snapshot
                        .map(|s| s.chat.entries.as_slice())
                        .unwrap_or_default(),
                    snapshot
                        .map(|s| s.source_frames.as_slice())
                        .unwrap_or_default(),
                    now,
                );
                if placeholders && let Some(preview) = chat_preview {
                    for source in &workspace.sources {
                        if preview.0.read().contains(&source.id)
                            && let acheflow_media_api::visual::SourceKind::Chat(settings) =
                                &source.kind
                        {
                            documents.insert(
                                source.id,
                                crate::visual_sources::test_document(settings, now),
                            );
                        }
                    }
                }
                documents
            },
            epoch_ms: frame_epoch_ms,
            scene: contents,
            size: workspace.stream(orientation).base.clone(),
            inputs,
            time,
        });
        state.anchor = Instant::now();
        if let Some(clock) = monitor_clock {
            clock.anchor(orientation, time, state.anchor);
        }
        state.revision += 1;
        version.set(state.revision);
    }));
    let fetch_shared = shared.clone();
    let client_telemetry = client.telemetry;
    let client_status = client.status;
    let client_connection = client.connection;
    use_future(move || {
        let shared = fetch_shared.clone();
        async move {
            let client = crate::server_access::client();
            loop {
                let started = Instant::now();
                let mut received = false;
                let request = {
                    let state = shared.lock().unwrap();
                    state.frame.as_ref().map(|f| {
                        (
                            state.owner.clone(),
                            state.server.clone(),
                            rendered_layers(&f.scene)
                                .map(|layer| layer.source_id)
                                .collect::<BTreeSet<_>>(),
                        )
                    })
                };
                if let Some((owner, server, ids)) = request {
                    let workspace = project.peek().clone();
                    let animated = workspace.sources.iter().any(|source| {
                        ids.contains(&source.id)
                            && matches!(
                                source.kind,
                                acheflow_media_api::visual::SourceKind::Arcade
                                    | acheflow_media_api::visual::SourceKind::AudioIndicator(_)
                            )
                    });
                    let downloaded = futures_util::future::join_all(
                        ids.iter()
                            .copied()
                            .filter(|id| {
                                workspace
                                    .sources
                                    .iter()
                                    .any(|s| s.id == *id && s.kind.is_video_input())
                            })
                            .map(|id| {
                                let client = client.clone();
                                let owner = owner.clone();
                                let workspace = workspace.clone();
                                async move {
                                    let url = crate::media::server_url(
                                        &workspace,
                                        &format!("/api/live/source/{id}?workspace={owner}"),
                                    )
                                    .ok()?;
                                    let (image, size) =
                                        crate::video_preview::download_snapshot(&client, &url)
                                            .await?;
                                    Some((
                                        id,
                                        SourceFrame {
                                            alpha: None,
                                            image: Arc::new(image),
                                            size,
                                        },
                                    ))
                                }
                            }),
                    )
                    .await;
                    received = animated || downloaded.iter().any(Option::is_some);
                    let mut state = shared.lock().unwrap();
                    if state.owner == owner && state.server == server {
                        let patterns = state.patterns.clone();
                        let telemetry = client_telemetry.peek();
                        let status = client_status.peek();
                        let telemetry = telemetry
                            .as_ref()
                            .filter(|t| t.workspace_id.as_deref() == Some(owner.as_str()));
                        let status = status
                            .as_ref()
                            .filter(|s| s.workspace_id.as_deref() == Some(owner.as_str()));
                        let time = state
                            .frame
                            .as_ref()
                            .map_or(0., |f| f.time + state.anchor.elapsed().as_secs_f64());
                        let mut inputs = downloaded.into_iter().flatten().collect();
                        state.visual_inputs.update_arcade(
                            &workspace.sources,
                            ids.into_iter(),
                            &mut inputs,
                            time,
                        );
                        state.visual_inputs.update(
                            &workspace.sources,
                            &mut inputs,
                            time,
                            |source_id, track_id| {
                                if client_connection.peek().is_some() {
                                    return None;
                                }
                                let source = status?
                                    .sources
                                    .iter()
                                    .find(|s| s.id == source_id && s.connected)?;
                                source
                                    .audio_tracks
                                    .iter()
                                    .find(|t| t.track_id == track_id && t.active)?;
                                let target = acheflow_media_api::live::MeterTarget::Source {
                                    source_id,
                                    track_id,
                                };
                                let meter =
                                    &telemetry?.meters.iter().find(|m| m.target == target)?.meter;
                                Some(meter.peak.into_iter().fold(0., f32::max))
                            },
                        );
                        if let Some(frame) = state.frame.as_mut() {
                            frame.inputs = inputs;
                            for (id, pattern) in patterns {
                                frame.inputs.entry(id).or_insert(pattern);
                            }
                        }
                        state.revision += 1;
                        version.set(state.revision);
                    }
                }
                crate::video_preview::wait_for_next_snapshot(
                    started,
                    crate::video_preview::preview_fps(preview_preferences),
                    received,
                )
                .await;
            }
        }
    });
    use_future(move || {
        let shared = shared.clone();
        async move {
            loop {
                let (boxes, next_error) = {
                    let state = shared.lock().unwrap();
                    (state.boxes.clone(), state.error.clone())
                };
                if let Some(mut metrics) = metrics
                    && *metrics.peek() != boxes
                {
                    metrics.set(boxes);
                }
                if *diagnostic.peek() != next_error {
                    diagnostic.set(next_error);
                }
                pause(100).await;
            }
        }
    });
    rsx! {object {class:"scene-gpu-preview","data":widget,"data-frame":"{version}",role:"img","aria-label":tr("GPU scene preview")}
    }
}
pub(crate) async fn pause(ms: u32) {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(ms).await;
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(std::time::Duration::from_millis(u64::from(ms))).await;
}
struct SceneWidget {
    shared: Shared,
    gpu: Option<GpuScene>,
    handle: Option<wgpu_context::DeviceHandle>,
    spatial: Option<acheflow_composition::spatial::SpatialRenderer>,
    spatial_resource: Option<(crate::project::Resolution, anyrender::ResourceId)>,
    painted: u64,
}
impl Widget for SceneWidget {
    fn can_create_surfaces(&mut self, ctx: &mut dyn RenderContext) {
        if let Some(handle) = ctx
            .renderer_specific_context()
            .and_then(|c| c.downcast::<wgpu_context::DeviceHandle>().ok())
        {
            self.gpu = Some(GpuScene::new(handle.device.clone(), handle.queue.clone()));
            self.handle = Some(*handle);
        }
    }
    fn destroy_surfaces(&mut self) {
        self.gpu = None;
        self.handle = None;
        self.spatial = None;
        self.spatial_resource = None;
    }
    fn requires_redraw(&self) -> bool {
        let state = self.shared.lock().unwrap();
        state.revision != self.painted
            || state.frame.as_ref().is_some_and(|f| {
                f.scene.visual_layers().any(|l| {
                    l.css.contains("animation")
                        || l.css.contains("transition")
                        || l.effects
                            .iter()
                            .any(|e| e.enabled && e.kind == crate::project::EffectKind::Wgsl)
                })
            })
    }
    fn paint(
        &mut self,
        ctx: &mut dyn RenderContext,
        _styles: &ComputedStyles,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Scene {
        let (frame, revision, editor, camera_zoom) = {
            let state = self.shared.lock().unwrap();
            (
                state.frame.clone().map(|mut f| {
                    f.time += state.anchor.elapsed().as_secs_f64();
                    f
                }),
                state.revision,
                state.editor.clone(),
                state.camera_zoom,
            )
        };
        let Some(mut frame) = frame else {
            return Scene::new();
        };
        let original_spatial = frame.scene.spatial.clone();
        if let Some(editor) = &editor {
            frame.size = crate::project::Resolution {
                width: width.clamp(16, 7680),
                height: height.clamp(16, 4320),
            };
            if let Some(spatial) = &mut frame.scene.spatial {
                spatial.camera = editor.camera();
            }
        }
        if self.gpu.is_none() {
            self.can_create_surfaces(ctx);
        }
        let Some(gpu) = self.gpu.as_mut() else {
            return Scene::new();
        };
        let mut scene = Scene::new();
        if let Some(editor) = &editor {
            let mut grid = Scene::new();
            crate::spatial_overlay::paint_grid(
                &mut grid,
                editor,
                glam::Vec2::new(
                    frame.size.width as f32 / scale as f32,
                    frame.size.height as f32 / scale as f32,
                ),
            );
            scene.append_scene(grid, Affine::scale(scale));
        }
        if frame.scene.spatial.is_some() {
            let result = (|| -> Result<(), String> {
                if self
                    .spatial
                    .as_ref()
                    .is_none_or(|s| s.size() != &frame.size)
                {
                    let renderer = acheflow_composition::spatial::SpatialRenderer::new(
                        self.handle.as_ref().ok_or("GPU device is missing")?.clone(),
                        frame.size.clone(),
                    )?;
                    if let Some((_, id)) = self.spatial_resource.take() {
                        ctx.unregister_resource(id);
                    }
                    self.spatial = Some(renderer);
                }
                let renderer = self.spatial.as_mut().unwrap();
                let texture = if editor.is_some() {
                    renderer.render_editor(&frame)?
                } else {
                    renderer.render(&frame)?
                };
                if self.spatial_resource.is_none() {
                    let id = ctx
                        .try_register_custom_resource(Box::new(texture))
                        .map_err(|e| format!("3D texture: {e:?}"))?;
                    self.spatial_resource = Some((frame.size.clone(), id));
                }
                let id = self.spatial_resource.as_ref().unwrap().1;
                scene.fill(
                    peniko::Fill::NonZero,
                    Affine::IDENTITY,
                    anyrender::PaintRef::Resource(peniko::ImageBrush {
                        image: id,
                        sampler: peniko::ImageSampler::default(),
                    }),
                    None,
                    &peniko::kurbo::Rect::new(
                        0.,
                        0.,
                        frame.size.width as f64,
                        frame.size.height as f64,
                    ),
                );
                Ok(())
            })();
            self.shared.lock().unwrap().error = result.err();
            self.shared.lock().unwrap().boxes.clear();
        } else {
            match gpu.prepare(ctx, &frame) {
                Ok(boxes) => {
                    self.shared.lock().unwrap().boxes = boxes;
                    self.shared.lock().unwrap().error = None;
                    gpu.draw(&mut scene, &frame.size);
                }
                Err(error) => {
                    self.shared.lock().unwrap().error = Some(error);
                }
            }
        }
        if let (Some(editor), Some(spatial)) = (&editor, &original_spatial) {
            let mut overlay = Scene::new();
            crate::spatial_overlay::paint(
                &mut overlay,
                editor,
                spatial,
                glam::Vec2::new(
                    frame.size.width as f32 / scale as f32,
                    frame.size.height as f32 / scale as f32,
                ),
            );
            scene.append_scene(overlay, Affine::scale(scale));
        }
        self.painted = revision;
        let mut scaled = Scene::new();
        let (width, height) = (f64::from(width), f64::from(height));
        let (frame_width, frame_height) =
            (f64::from(frame.size.width), f64::from(frame.size.height));
        if let Some(zoom) = camera_zoom {
            let fit = (width / frame_width).min(height / frame_height);
            let zoom = fit * f64::from(zoom) / 100.;
            let offset = (
                (width - frame_width * zoom) / 2.,
                (height - frame_height * zoom) / 2.,
            );
            scaled.push_clip_layer(
                peniko::Fill::NonZero,
                Affine::IDENTITY,
                &peniko::kurbo::Rect::new(0., 0., width, height),
            );
            scaled.append_scene(scene, Affine::translate(offset) * Affine::scale(zoom));
            scaled.pop_layer();
        } else {
            scaled.append_scene(
                scene,
                Affine::scale_non_uniform(width / frame_width, height / frame_height),
            );
        }
        scaled
    }
}

fn visual_now_ms() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

#[cfg(test)]
mod draft_capture_tests {
    use super::*;
    use acheflow_media_api::{
        audio::{AudioStrip, TrackKey},
        spatial::{ObjectKind, SceneObject},
        visual::SourceKind,
    };

    #[test]
    fn indicator_telemetry_and_capture_follow_visible_scene_layers() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.add_source();
        workspace.sources[0].kind =
            SourceKind::AudioIndicator(acheflow_media_api::visual::AudioIndicatorSource {
                audio_source_id: Some(2),
                ..Default::default()
            });
        workspace.sources[1].kind = SourceKind::Microphone {
            device_id: "test-device".into(),
            mode: None,
        };
        let scene_id = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene_id, 1);
        workspace.add_scene(Orientation::Vertical);
        assert!(scene_has_audio_indicator(&workspace, &workspace.scenes[0]));
        assert!(!scene_has_audio_indicator(&workspace, &workspace.scenes[1]));
        assert_eq!(
            draft_capture_sources(&workspace, &workspace.scenes[0]),
            BTreeSet::from([2])
        );
        workspace.migrate_spatial();
        workspace.scenes[0].spatial.as_mut().unwrap().objects[0].visible = false;
        assert!(!scene_has_audio_indicator(&workspace, &workspace.scenes[0]));
        assert!(draft_capture_sources(&workspace, &workspace.scenes[0]).is_empty());
        workspace.scenes[0].spatial.as_mut().unwrap().objects[0].visible = true;
        workspace.scenes[0].layers.clear();
        assert!(!scene_has_audio_indicator(&workspace, &workspace.scenes[0]));
    }

    #[test]
    fn draft_capture_uses_rendered_viewports_and_routed_audio_only() {
        let mut workspace = Workspace::default();
        let scene_id = workspace.add_scene(Orientation::Horizontal);
        for _ in 0..6 {
            workspace.add_source();
        }
        for (index, device) in [(3, "routed"), (4, "unrouted")] {
            workspace.sources[index].kind = SourceKind::Microphone {
                device_id: device.into(),
                mode: None,
            };
        }
        workspace.sources[5].kind = SourceKind::Chat(Default::default());
        workspace.add_layer(scene_id, 1);
        workspace.add_layer(scene_id, 6);
        assert_eq!(
            draft_capture_sources(&workspace, &workspace.scenes[0]),
            BTreeSet::from([1])
        );
        workspace.migrate_spatial();
        let scene = &mut workspace.scenes[0];
        for (id, visible) in [(2, true), (3, false)] {
            scene.spatial.as_mut().unwrap().objects.push(SceneObject {
                id: u64::from(id),
                name: format!("Viewport {id}"),
                visible,
                transform: Default::default(),
                kind: ObjectKind::Viewport {
                    primary: false,
                    canvas: workspace.horizontal.base.clone(),
                    layers: vec![Layer {
                        source_id: id,
                        ..Default::default()
                    }],
                },
            });
        }
        scene.audio.strips.extend([
            AudioStrip::new(
                TrackKey {
                    source_id: 4,
                    track_id: 0,
                },
                true,
            ),
            AudioStrip::new(
                TrackKey {
                    source_id: 5,
                    track_id: 0,
                },
                false,
            ),
        ]);
        assert_eq!(
            draft_capture_sources(&workspace, &workspace.scenes[0]),
            BTreeSet::from([1, 2, 4])
        );
        workspace.scenes[0].spatial.as_mut().unwrap().objects[0].visible = false;
        assert_eq!(
            draft_capture_sources(&workspace, &workspace.scenes[0]),
            BTreeSet::from([2, 4])
        );
    }
}
