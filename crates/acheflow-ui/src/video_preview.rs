//! Reuse GPU textures rather than growing Blitz's URL/image caches per snapshot.
use crate::localization::{tr, tr_text};
use acheflow_media_api::{live::PREVIEW_FRAME_ID_HEADER, workspace::Resolution};
use anyrender::{PaintRef, PaintScene, RenderContext, ResourceId, Scene};
use blitz_dom::{Widget, node::ComputedStyles};
use dioxus_native::{CustomWidgetAttr, prelude::*};
use peniko::{
    Fill, ImageBrush, ImageSampler,
    kurbo::{Affine, Rect},
};
use std::sync::{Arc, Mutex};
use web_time::{Duration, Instant};
use wgpu_context::DeviceHandle;

struct Frame {
    sequence: u64,
    snapshot_id: Option<u64>,
    received_at: Instant,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}
type Latest = Arc<Mutex<Option<Arc<Frame>>>>;
const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const FROZEN_FRAME_DELAY: Duration = Duration::from_secs(3);
pub(crate) const DEFAULT_PREVIEW_FPS: u32 = 10;
pub(crate) const MAX_PREVIEW_FPS: u32 = 60;

type PreviewPreferences = Signal<crate::workspaces::Catalog>;

pub(crate) fn preview_fps(preferences: Option<PreviewPreferences>) -> u32 {
    preferences.map_or(DEFAULT_PREVIEW_FPS, |catalog| catalog.peek().preview_fps())
}

pub(crate) async fn wait_for_next_snapshot(started: Instant, fps: u32, received: bool) {
    let target = if received {
        Duration::from_secs_f64(1. / f64::from(fps))
    } else {
        Duration::from_millis(500)
    };
    let remaining = target.saturating_sub(started.elapsed());
    #[cfg(target_arch = "wasm32")]
    crate::scene_preview::pause((remaining.as_secs_f64() * 1000.).ceil() as u32).await;
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(remaining).await;
}

#[component]
pub(crate) fn PreviewRate(#[props(default)] compact: bool) -> Element {
    let Some(mut catalog) = try_consume_context::<PreviewPreferences>() else {
        return rsx! {};
    };
    let slider = rsx! {
        crate::slider::Slider {
            label:tr("Preview FPS"),unit:" FPS",value:catalog.read().preview_fps() as i32,
            min:1,max:MAX_PREVIEW_FPS as i32,reset:Some(DEFAULT_PREVIEW_FPS as i32),
            change:move |fps:i32| catalog.write().set_preview_fps(fps as u32),
        }
    };
    if compact {
        return rsx! {div {class:"padded", {slider}}};
    }
    rsx! {
        section {class:"panel",
            div {class:"panel-heading",h2 {{tr("Preview")}}}
            div {class:"padded", {slider}
                p {class:"form-help",{tr("Studio previews sample up to the format FPS. Actual refresh depends on the source, server and connection.")}}
            }
        }
    }
}

#[component]
pub fn VideoPreview(
    url: String,
    #[props(default = "live-preview")] class: &'static str,
    #[props(default)] fit: bool,
    #[props(default)] max_fps: Option<u32>,
    #[props(default)] encoded: bool,
) -> Element {
    let identity = crate::server_access::identity().or_else(|| {
        try_consume_context::<crate::server_access::UnverifiedSession>()
            .and_then(|session| session.identity())
    });
    let scope = (url, encoded, identity);
    let preferences = try_consume_context::<PreviewPreferences>();
    let latest: Latest = use_hook(|| Arc::new(Mutex::new(None)));
    let widget_latest = latest.clone();
    let widget = use_hook(move || {
        CustomWidgetAttr::new(PreviewWidget {
            latest: widget_latest,
            gpu: None,
            fit,
        })
    });
    let mut version = use_signal(|| 0u64);
    let mut notice = use_signal(|| Some(waiting_notice(encoded)));
    let mut active_scope = use_signal(|| scope.clone());
    let resource_latest = latest.clone();
    use_resource(use_reactive((&scope, &max_fps), move |(scope, max_fps)| {
        let latest = resource_latest.clone();
        if *active_scope.peek() != scope {
            *latest.lock().unwrap() = None;
            active_scope.set(scope.clone());
            notice.set(Some(waiting_notice(scope.1)));
        }
        let (url, encoded, _) = scope;
        async move {
            let client = crate::server_access::client();
            loop {
                let started = Instant::now();
                let previous = latest
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|frame| frame.snapshot_id.map(|id| (id, frame.received_at)));
                let result =
                    fetch_snapshot(&client, &url, encoded, previous.map(|(id, _)| id)).await;
                let received = result.is_ok();
                let sequence = *version.peek() + 1;
                let message = match result {
                    Ok(Some(snapshot)) => {
                        let rgba = image::DynamicImage::ImageRgb8(snapshot.image).to_rgba8();
                        *latest.lock().unwrap() = Some(Arc::new(Frame {
                            sequence,
                            snapshot_id: snapshot.id,
                            received_at: Instant::now(),
                            width: rgba.width(),
                            height: rgba.height(),
                            rgba: rgba.into_raw(),
                        }));
                        version.set(sequence);
                        None
                    }
                    Ok(None) => {
                        let frozen = previous.is_some_and(|(_, received_at)| {
                            received_at.elapsed() >= FROZEN_FRAME_DELAY
                        });
                        (frozen || notice.peek().is_some()).then_some("Waiting for a new frame…")
                    }
                    Err(SnapshotError::AccessDenied) => {
                        if latest.lock().unwrap().take().is_some() {
                            version.set(sequence);
                        }
                        Some("Access to this preview was denied.")
                    }
                    Err(SnapshotError::Unavailable(message)) => Some(message),
                };
                if *notice.peek() != message {
                    notice.set(message);
                }
                let fps = preview_fps(preferences).min(max_fps.unwrap_or(MAX_PREVIEW_FPS).max(1));
                let fps = if encoded {
                    fps.min(acheflow_media_api::live::ENCODED_PREVIEW_SNAPSHOT_FPS)
                } else {
                    fps
                };
                wait_for_next_snapshot(started, fps, received).await;
            }
        }
    }));
    let version = version();
    let current = *active_scope.read() == scope;
    let message = if current {
        notice()
    } else {
        Some(waiting_notice(encoded))
    };
    let has_frame = current && latest.lock().unwrap().is_some();
    let frozen = message.is_some() && has_frame;
    let label = if frozen {
        "Last received video frame"
    } else if message.is_some() {
        "Video preview"
    } else {
        "Live video snapshot"
    };
    rsx! {
        div {class:"video-preview-wrapper",
            object {class,style:if has_frame {""}else{"visibility:hidden"},
                "data":widget,"data-frame":"{version}",role:"img","aria-label":tr(label)}
            if let Some(message)=message {
                div {class:"video-preview-message", role:"status",
                    if frozen {strong {{tr("Preview frozen · ")}}}
                    {tr_text(message)}
                }
            }
        }
    }
}

/// A preview surface shared with Relay's client-side decoder.
#[derive(Clone)]
pub(crate) struct Playback {
    latest: Latest,
    sequence: Signal<u64>,
}

impl Playback {
    pub(crate) fn update(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        let sequence = self.sequence.peek().wrapping_add(1);
        *self.latest.lock().unwrap() = Some(Arc::new(Frame {
            sequence,
            snapshot_id: None,
            received_at: Instant::now(),
            width,
            height,
            rgba,
        }));
        self.sequence.set(sequence);
    }

    pub(crate) fn clear(&mut self) {
        if self.latest.lock().unwrap().take().is_some() {
            let sequence = self.sequence.peek().wrapping_add(1);
            self.sequence.set(sequence);
        }
    }
}

pub(crate) fn use_playback() -> (Playback, Element) {
    let latest: Latest = use_hook(|| Arc::new(Mutex::new(None)));
    let widget_latest = latest.clone();
    let widget = use_hook(move || {
        CustomWidgetAttr::new(PreviewWidget {
            latest: widget_latest,
            gpu: None,
            fit: true,
        })
    });
    let sequence = use_signal(|| 0u64);
    let version = sequence();
    let valid = latest.lock().unwrap().is_some();
    let surface = rsx! {
        object {class:"live-preview relay-preview-video",style:if valid {""}else{"visibility:hidden"},
            "data":widget,"data-frame":"{version}",role:"img","aria-label":tr("Video preview")}
    };
    (Playback { latest, sequence }, surface)
}

fn waiting_notice(encoded: bool) -> &'static str {
    if encoded {
        "Starting encoded preview…"
    } else {
        "Waiting for preview…"
    }
}

pub(crate) async fn download_snapshot(
    client: &reqwest::Client,
    url: &str,
) -> Option<(image::RgbImage, Resolution)> {
    let snapshot = fetch_snapshot(client, url, false, None).await.ok()??;
    Some((snapshot.image, snapshot.native_size))
}

struct Snapshot {
    image: image::RgbImage,
    native_size: Resolution,
    id: Option<u64>,
}

enum SnapshotError {
    AccessDenied,
    Unavailable(&'static str),
}

impl From<&'static str> for SnapshotError {
    fn from(message: &'static str) -> Self {
        Self::Unavailable(message)
    }
}

async fn fetch_snapshot(
    client: &reqwest::Client,
    url: &str,
    encoded: bool,
    previous_id: Option<u64>,
) -> Result<Option<Snapshot>, SnapshotError> {
    let response = crate::server_access::authorize(client.get(url), url)
        .map_err(|_| "Connect to the workspace server to view the preview.")?
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await
        .map_err(|_| "Preview connection interrupted.")?;
    if response.status() != reqwest::StatusCode::OK {
        let message = match response.status().as_u16() {
            401 | 403 => return Err(SnapshotError::AccessDenied),
            202 => "Starting encoded preview…",
            429 if response
                .headers()
                .get("x-acheflow-preview-paused")
                .is_some_and(|value| value == "egress") =>
            {
                "Preview paused to prioritize stream outputs."
            }
            429 => "All encoded preview slots are busy. Retrying…",
            422 => {
                "This profile cannot be encoded by the server. Check the output settings and FFmpeg."
            }
            502 => "The preview encoder or decoder stopped. Retrying…",
            _ => "Preview unavailable.",
        };
        return Err(message.into());
    }
    let id = response
        .headers()
        .get(PREVIEW_FRAME_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let dimension = |name: &str| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()?
            .parse::<u32>()
            .ok()
    };
    let native_size = dimension("x-frame-width").zip(dimension("x-frame-height"));
    if response
        .content_length()
        .is_some_and(|n| n > MAX_SNAPSHOT_BYTES as u64)
    {
        return Err("Preview frame exceeds the size limit.".into());
    }
    let format = match response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    {
        Some("image/png") => image::ImageFormat::Png,
        _ if encoded => {
            return Err(
                "The connected server returned a framing snapshot. Update it for encoded preview."
                    .into(),
            );
        }
        _ => image::ImageFormat::Jpeg,
    };
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "Preview frame download interrupted.")?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err("Preview frame exceeds the size limit.".into());
    }
    if id.is_some() && id == previous_id {
        return Ok(None);
    }
    let (image, native_size) = decode_snapshot(&bytes, native_size, format).ok_or(
        SnapshotError::Unavailable("Unable to decode the preview frame."),
    )?;
    Ok(Some(Snapshot {
        image,
        native_size,
        id,
    }))
}

fn decode_snapshot(
    bytes: &[u8],
    native_size: Option<(u32, u32)>,
    format: image::ImageFormat,
) -> Option<(image::RgbImage, acheflow_media_api::workspace::Resolution)> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    // The server sends native-resolution JPEGs, including portrait and 4K frames.
    limits.max_image_width = Some(7680);
    limits.max_image_height = Some(7680);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.to_rgb8();
    // Older servers have no dimension headers; retain their snapshot aspect ratio.
    let (width, height) = native_size.unwrap_or_else(|| image.dimensions());
    if width == 0 || height == 0 || width > 7680 || height > 7680 {
        return None;
    }
    Some((
        image,
        acheflow_media_api::workspace::Resolution { width, height },
    ))
}

struct Target {
    texture: wgpu::Texture,
    id: ResourceId,
}
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    targets: Vec<Target>,
    sequence: u64,
    current: usize,
}
struct PreviewWidget {
    latest: Latest,
    gpu: Option<Gpu>,
    fit: bool,
}

fn source_fit(frame_width: f64, frame_height: f64, width: f64, height: f64) -> Affine {
    let scale = (width / frame_width).min(height / frame_height);
    let left = (width - frame_width * scale) / 2.;
    let top = (height - frame_height * scale) / 2.;
    Affine::translate((left, top)) * Affine::scale(scale)
}

impl Widget for PreviewWidget {
    fn can_create_surfaces(&mut self, ctx: &mut dyn RenderContext) {
        if let Some(handle) = ctx
            .renderer_specific_context()
            .and_then(|c| c.downcast::<DeviceHandle>().ok())
        {
            self.gpu = Some(Gpu {
                device: handle.device.clone(),
                queue: handle.queue.clone(),
                targets: vec![],
                sequence: 0,
                current: 0,
            });
        }
    }
    fn destroy_surfaces(&mut self) {
        self.gpu = None;
    }
    fn requires_redraw(&self) -> bool {
        self.latest.lock().unwrap().as_ref().is_some_and(|frame| {
            self.gpu
                .as_ref()
                .is_none_or(|gpu| gpu.sequence != frame.sequence)
        })
    }
    fn paint(
        &mut self,
        ctx: &mut dyn RenderContext,
        _styles: &ComputedStyles,
        width: u32,
        height: u32,
        _scale: f64,
    ) -> Scene {
        let mut scene = Scene::new();
        let Some(frame) = self.latest.lock().unwrap().clone() else {
            return scene;
        };
        if width == 0 || height == 0 {
            return scene;
        }
        if self.gpu.is_none() {
            self.can_create_surfaces(ctx);
        }
        let Some(gpu) = self.gpu.as_mut() else {
            return scene;
        };
        let limit = gpu.device.limits().max_texture_dimension_2d;
        if !(1..=limit).contains(&frame.width) || !(1..=limit).contains(&frame.height) {
            gpu.sequence = frame.sequence;
            return scene;
        }
        if gpu
            .targets
            .first()
            .is_some_and(|t| t.texture.width() != frame.width || t.texture.height() != frame.height)
        {
            for target in gpu.targets.drain(..) {
                ctx.unregister_resource(target.id);
            }
            gpu.sequence = 0;
        }
        if gpu.targets.is_empty() {
            for _ in 0..2 {
                let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Live preview reusable frame"),
                    size: wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let Ok(id) = ctx.try_register_custom_resource(Box::new(texture.clone())) else {
                    for target in gpu.targets.drain(..) {
                        ctx.unregister_resource(target.id);
                    }
                    return scene;
                };
                gpu.targets.push(Target { texture, id });
            }
        }
        if gpu.sequence != frame.sequence {
            gpu.current = (gpu.current + 1) % gpu.targets.len();
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &gpu.targets[gpu.current].texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &frame.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(frame.width * 4),
                    rows_per_image: Some(frame.height),
                },
                wgpu::Extent3d {
                    width: frame.width,
                    height: frame.height,
                    depth_or_array_layers: 1,
                },
            );
            gpu.sequence = frame.sequence;
        }
        let (width, height) = (f64::from(width), f64::from(height));
        let (frame_width, frame_height) = (f64::from(frame.width), f64::from(frame.height));
        let transform = if self.fit {
            source_fit(frame_width, frame_height, width, height)
        } else {
            Affine::scale_non_uniform(width / frame_width, height / frame_height)
        };
        scene.fill(
            Fill::NonZero,
            transform,
            PaintRef::Resource(ImageBrush {
                image: gpu.targets[gpu.current].id,
                sampler: ImageSampler::default(),
            }),
            None,
            &Rect::new(0., 0., frame_width, frame_height),
        );
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb([210, 50, 30]));
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
            .encode_image(&image)
            .unwrap();
        bytes
    }

    #[tokio::test]
    async fn preview_keeps_the_last_frame_through_a_failed_refresh() {
        use blitz_dom::{Document, DocumentConfig};
        use dioxus_native::DioxusDocument;
        use std::{
            cell::Cell,
            rc::Rc,
            sync::atomic::{AtomicU16, AtomicU64, Ordering},
        };

        struct PreviewFixture {
            url: String,
            active_url: Cell<Option<Signal<String>>>,
        }
        #[component]
        fn Fixture() -> Element {
            let fixture = use_context::<Rc<PreviewFixture>>();
            let active_url = use_signal(|| fixture.url.clone());
            fixture.active_url.set(Some(active_url));
            rsx! {
                style {{include_str!("dashboard.css")}}
                div {class:"live-preview-frame", style:"width:320px; aspect-ratio:16 / 9;",
                    VideoPreview {url:active_url()}
                }
            }
        }

        let status = Arc::new(AtomicU16::new(200));
        let responses = status.clone();
        let frame_id = Arc::new(AtomicU64::new(1));
        let response_frame_id = frame_id.clone();
        let frame = jpeg(32, 24);
        let app = axum::Router::new().route(
            "/preview",
            axum::routing::get(move || {
                let code = responses.load(Ordering::Acquire);
                let id = response_frame_id.load(Ordering::Acquire);
                let frame = frame.clone();
                async move {
                    (
                        axum::http::StatusCode::from_u16(code).unwrap(),
                        [
                            ("content-type", "image/jpeg".to_owned()),
                            ("x-frame-id", id.to_string()),
                        ],
                        frame,
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/preview", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let fixture = Rc::new(PreviewFixture {
            url,
            active_url: Cell::new(None),
        });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(Fixture).with_root_context(fixture.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        async fn wait_for(doc: &mut DioxusDocument, selector: &str) {
            tokio::time::timeout(std::time::Duration::from_secs(6), async {
                loop {
                    while doc.poll(None) {}
                    if doc
                        .inner
                        .borrow()
                        .query_selector(selector)
                        .unwrap()
                        .is_some()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("preview did not render {selector}"));
        }
        wait_for(&mut doc, "object[data-frame='1']").await;
        frame_id.store(2, Ordering::Release);
        wait_for(
            &mut doc,
            "object[data-frame='2'][aria-label='Live video snapshot']",
        )
        .await;
        wait_for(
            &mut doc,
            "object[data-frame='2'][aria-label='Last received video frame']",
        )
        .await;
        frame_id.store(3, Ordering::Release);
        wait_for(
            &mut doc,
            "object[data-frame='3'][aria-label='Live video snapshot']",
        )
        .await;
        status.store(503, Ordering::Release);
        wait_for(&mut doc, "object[aria-label='Last received video frame']").await;
        doc.inner.borrow_mut().resolve(0.);
        {
            let inner = doc.inner.borrow();
            let object = inner.query_selector("object").unwrap().unwrap();
            let size = inner.get_node(object).unwrap().final_layout().size;
            assert_eq!((size.width, size.height), (320., 180.));
        }
        let readout = |doc: &DioxusDocument| {
            let inner = doc.inner.borrow();
            let node = inner
                .query_selector(".video-preview-message")
                .unwrap()
                .unwrap();
            inner.get_node(node).unwrap().text_content()
        };
        assert!(readout(&doc).contains("Preview frozen"));
        status.store(401, Ordering::Release);
        wait_for(&mut doc, "object[aria-label='Video preview']").await;
        assert!(!readout(&doc).contains("Preview frozen"));
        status.store(200, Ordering::Release);
        wait_for(&mut doc, "object[aria-label='Live video snapshot']").await;
        assert!(
            doc.inner
                .borrow()
                .query_selector(".video-preview-message")
                .unwrap()
                .is_none()
        );
        status.store(503, Ordering::Release);
        wait_for(&mut doc, "object[aria-label='Last received video frame']").await;
        fixture
            .active_url
            .get()
            .unwrap()
            .set(format!("{}?target=other", fixture.url));
        wait_for(
            &mut doc,
            "object[aria-label='Video preview'][style='visibility:hidden']",
        )
        .await;
        server.abort();
    }

    #[test]
    fn source_preview_fits_portrait_and_landscape_camera_modes() {
        for (frame, (width, height), expected) in [
            (
                Rect::new(0., 0., 1080., 1920.),
                (1280., 200.),
                Rect::new(583.75, 0., 696.25, 200.),
            ),
            (
                Rect::new(0., 0., 1920., 1080.),
                (320., 220.),
                Rect::new(0., 20., 320., 200.),
            ),
        ] {
            assert_eq!(
                source_fit(frame.width(), frame.height(), width, height).transform_rect_bbox(frame),
                expected,
            );
        }
    }

    #[test]
    fn native_hd_and_4k_snapshots_keep_their_pixels_and_dimensions() {
        for (width, height) in [(1920, 1080), (1080, 1920), (3840, 2160), (2160, 3840)] {
            let (image, size) = decode_snapshot(
                &jpeg(width, height),
                Some((width, height)),
                image::ImageFormat::Jpeg,
            )
            .expect("native server snapshots must reach source and studio previews");
            assert_eq!(image.dimensions(), (width, height));
            assert_eq!((size.width, size.height), (width, height));
            let pixel = image.get_pixel(width / 2, height / 2).0;
            assert!(pixel[0] > 190 && pixel[1] < 70 && pixel[2] < 50);
        }
    }

    #[test]
    fn legacy_snapshots_keep_native_headers_or_fall_back_to_jpeg_dimensions() {
        let bytes = jpeg(480, 270);
        for (headers, expected) in [(Some((1920, 1080)), (1920, 1080)), (None, (480, 270))] {
            let (image, size) = decode_snapshot(&bytes, headers, image::ImageFormat::Jpeg).unwrap();
            assert_eq!(image.dimensions(), (480, 270));
            assert_eq!((size.width, size.height), expected);
        }
    }

    #[test]
    fn encoded_preview_png_preserves_decoded_pixels() {
        use image::ImageEncoder;
        let pixels = [22, 88, 252, 81, 50, 32];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&pixels, 2, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let (image, size) = decode_snapshot(&bytes, Some((2, 1)), image::ImageFormat::Png).unwrap();
        assert_eq!(image.as_raw(), &pixels);
        assert_eq!((size.width, size.height), (2, 1));
    }

    #[test]
    fn malformed_and_oversized_snapshot_dimensions_are_rejected() {
        assert!(decode_snapshot(b"invalid JPEG", None, image::ImageFormat::Jpeg).is_none());
        assert!(decode_snapshot(&jpeg(7681, 1), None, image::ImageFormat::Jpeg).is_none());
        let bytes = jpeg(16, 16);
        for size in [(0, 16), (16, 0), (7681, 16), (16, 7681)] {
            assert!(decode_snapshot(&bytes, Some(size), image::ImageFormat::Jpeg).is_none());
        }
    }
}
