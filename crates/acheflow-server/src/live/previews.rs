use super::*;

pub async fn preview(
    State(runtime): State<RuntimeState>,
    Path(format): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let orientation = match format.as_str() {
        "horizontal.jpg" => acheflow_media_api::workspace::Orientation::Horizontal,
        "vertical.jpg" => acheflow_media_api::workspace::Orientation::Vertical,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let output = match query
        .get("output")
        .map(|index| index.parse::<usize>())
        .transpose()
    {
        Ok(output) => output,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if runtime.preview_link_busy() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-acheflow-preview-paused", "egress")],
        )
            .into_response();
    }
    let (encoded, snapshot_format) = match query.get("mode").map(String::as_str) {
        Some("encoded") if output.is_some() => (
            Some(runtime.capabilities.lock().await.clone()),
            SnapshotFormat::Jpeg,
        ),
        Some("lossless") => (None, SnapshotFormat::Png),
        None => (None, SnapshotFormat::Jpeg),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let (frames, resolution, cache) = {
        let mut formats = runtime.formats.lock().await;
        let profile = {
            let workspace = runtime.workspace.read().unwrap();
            let workspace = workspace.as_ref();
            if query
                .get("workspace")
                .is_some_and(|id| workspace.is_none_or(|w| &w.id != id))
            {
                return StatusCode::NOT_FOUND.into_response();
            }
            output.and_then(|index| workspace?.stream(orientation).outputs.get(index).cloned())
        };
        let Some(format) = formats.iter_mut().find(|f| f.orientation == orientation) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if query.get("run").is_some_and(|id| id != &format.run_id)
            || (format.pinned.is_some() && output.is_some())
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        if let (Some(index), Some(capabilities)) = (output, encoded.as_ref()) {
            let Some(profile) = profile else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let view = format.encoded_view(index, profile, capabilities);
            // No compositor or workspace lock is needed to serve a snapshot.
            drop(formats);
            return match view {
                Ok(view) => view.response().await,
                Err(status) => status.into_response(),
            };
        }
        let resolution = if output.is_some() {
            let Some(profile) = profile else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let Some(size) = preview_size(&profile.resolution) else {
                return StatusCode::UNPROCESSABLE_ENTITY.into_response();
            };
            Some(size)
        } else {
            None
        };
        (
            format.frame.clone(),
            resolution,
            format.preview_cache.clone(),
        )
    };
    cache
        .lock()
        .await
        .response(&frames, resolution, snapshot_format)
        .await
}

fn preview_size(size: &Resolution) -> Option<Resolution> {
    if !(1..=7680).contains(&size.width) || !(1..=7680).contains(&size.height) {
        return None;
    }
    let pixels = f64::from(size.width) * f64::from(size.height);
    let scale = (8_294_400. / pixels).sqrt().min(1.);
    Some(Resolution {
        width: (f64::from(size.width) * scale).floor().max(1.) as u32,
        height: (f64::from(size.height) * scale).floor().max(1.) as u32,
    })
}
pub async fn renew_source_preview(
    State(runtime): State<RuntimeState>,
    Json(request): Json<SourcePreviewRequest>,
) -> Result<Json<()>, (StatusCode, Json<ApiError>)> {
    runtime
        .renew_source_preview(request)
        .await
        .map_err(invalid)?;
    Ok(Json(()))
}

pub async fn source_preview(
    State(runtime): State<RuntimeState>,
    Path(id): Path<u32>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if runtime.preview_link_busy() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-acheflow-preview-paused", "egress")],
        )
            .into_response();
    }
    let frame = {
        let workspace = runtime.workspace.read().unwrap();
        if query
            .get("workspace")
            .is_some_and(|id| workspace.as_ref().is_none_or(|w| &w.id != id))
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        runtime.inputs.lock().unwrap().get(&id).and_then(|input| {
            if !input.connected.load(std::sync::atomic::Ordering::Acquire) {
                return None;
            }
            input
                .frame
                .read()
                .unwrap()
                .as_ref()
                .filter(|f| f.received.elapsed() < std::time::Duration::from_secs(2))
                .map(|f| f.image.clone())
        })
    };
    image_response(frame, None).await
}
async fn image_response(
    frame: Option<Arc<image::RgbImage>>,
    resolution: Option<Resolution>,
) -> Response {
    let Some(frame) = frame else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match encode_preview(frame, resolution, SnapshotFormat::Jpeg).await {
        Some(snapshot) => snapshot.response(None),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotFormat {
    Jpeg,
    Png,
}

struct PreviewSnapshot {
    format: SnapshotFormat,
    bytes: axum::body::Bytes,
    width: u32,
    height: u32,
}

impl PreviewSnapshot {
    fn response(&self, frame_id: Option<u64>) -> Response {
        let mut response = (
            [
                (
                    header::CONTENT_TYPE,
                    match self.format {
                        SnapshotFormat::Jpeg => "image/jpeg",
                        SnapshotFormat::Png => "image/png",
                    },
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            self.bytes.clone(),
        )
            .into_response();
        response
            .headers_mut()
            .insert("x-frame-width", self.width.into());
        response
            .headers_mut()
            .insert("x-frame-height", self.height.into());
        if let Some(frame_id) = frame_id {
            response
                .headers_mut()
                .insert(PREVIEW_FRAME_ID_HEADER, frame_id.into());
        }
        response
    }
}

pub(crate) fn next_preview_frame_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(crate) struct PreviewCache {
    frame: Weak<image::RgbImage>,
    frame_id: u64,
    snapshots: VecDeque<PreviewSnapshot>,
}

impl PreviewCache {
    async fn response(
        &mut self,
        frames: &tokio::sync::watch::Receiver<Arc<image::RgbImage>>,
        resolution: Option<Resolution>,
        format: SnapshotFormat,
    ) -> Response {
        // Read the current frame after waiting for an in-progress encode. Slow
        // clients then skip old frames instead of building up an encode backlog.
        let frame = frames.borrow().clone();
        let resolution = resolution.or_else(|| {
            if format != SnapshotFormat::Png {
                return None;
            }
            preview_size(&Resolution {
                width: frame.width(),
                height: frame.height(),
            })
        });
        let dimensions = resolution
            .as_ref()
            .map_or_else(|| frame.dimensions(), |size| (size.width, size.height));
        let identity = Arc::downgrade(&frame);
        if !self.frame.ptr_eq(&identity) {
            self.snapshots.clear();
            self.frame = identity;
            self.frame_id = next_preview_frame_id();
        }
        if let Some(snapshot) = self.snapshots.iter().find(|snapshot| {
            snapshot.format == format && (snapshot.width, snapshot.height) == dimensions
        }) {
            return snapshot.response(Some(self.frame_id));
        }
        let Some(snapshot) = encode_preview(frame, resolution, format).await else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let response = snapshot.response(Some(self.frame_id));
        if self.snapshots.len() == 4 {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(snapshot);
        response
    }
}

async fn encode_preview(
    frame: Arc<image::RgbImage>,
    resolution: Option<Resolution>,
    format: SnapshotFormat,
) -> Option<PreviewSnapshot> {
    tokio::task::spawn_blocking(move || {
        let resized = resolution
            .filter(|size| frame.dimensions() != (size.width, size.height))
            .map(|size| {
                image::imageops::resize(
                    frame.as_ref(),
                    size.width,
                    size.height,
                    image::imageops::FilterType::CatmullRom,
                )
            });
        let frame = resized.as_ref().unwrap_or(frame.as_ref());
        let bytes = match format {
            SnapshotFormat::Jpeg => {
                let mut bytes = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
                    .encode_image(frame)?;
                bytes.into()
            }
            SnapshotFormat::Png => crate::encoded_preview::encode_png(frame)?,
        };
        Ok::<_, image::ImageError>(PreviewSnapshot {
            format,
            bytes,
            width: frame.width(),
            height: frame.height(),
        })
    })
    .await
    .ok()?
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_framing_preview_uses_the_profile_dimensions() {
        use acheflow_media_api::workspace::Resolution;
        let target = Resolution {
            width: 320,
            height: 180,
        };
        assert_eq!(preview_size(&target), Some(target.clone()));
        assert_eq!(
            preview_size(&Resolution {
                width: 7680,
                height: 4320
            }),
            Some(Resolution {
                width: 3840,
                height: 2160
            })
        );
        let response =
            image_response(Some(Arc::new(image::RgbImage::new(640, 480))), Some(target)).await;
        assert_eq!(response.headers()["x-frame-width"], "320");
        assert_eq!(response.headers()["x-frame-height"], "180");
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(
            image::load_from_memory(&bytes)
                .unwrap()
                .to_rgb8()
                .dimensions(),
            (320, 180)
        );
    }
    #[tokio::test]
    async fn format_snapshot_cache_reuses_the_frame_and_expires_on_publish() {
        let (tx, rx) = tokio::sync::watch::channel(Arc::new(image::RgbImage::new(32, 24)));
        let mut cache = PreviewCache::default();
        let first = cache.response(&rx, None, SnapshotFormat::Jpeg).await;
        assert_eq!(first.status(), StatusCode::OK);
        let frame_id = first.headers()["x-frame-id"].clone();
        let previous = cache.snapshots[0].bytes.clone();
        let response = cache.response(&rx, None, SnapshotFormat::Jpeg).await;
        assert_eq!(response.headers()["x-frame-id"], frame_id);
        let reused = axum::body::to_bytes(response.into_body(), 16 * 1024)
            .await
            .unwrap();
        assert_eq!(previous.as_ptr(), reused.as_ptr());
        tx.send_replace(Arc::new(image::RgbImage::new(32, 24)));
        let next = cache.response(&rx, None, SnapshotFormat::Jpeg).await;
        assert_ne!(
            next.headers()["x-frame-id"],
            frame_id,
            "new frames can have identical pixels"
        );
        assert_eq!(
            axum::body::to_bytes(next.into_body(), 16 * 1024)
                .await
                .unwrap(),
            previous
        );
        tx.send_replace(Arc::new(image::RgbImage::from_pixel(
            32,
            24,
            image::Rgb([255, 255, 255]),
        )));
        assert_eq!(
            cache
                .response(&rx, None, SnapshotFormat::Jpeg)
                .await
                .status(),
            StatusCode::OK
        );
        assert_ne!(previous, cache.snapshots[0].bytes);
        assert_eq!(cache.snapshots.len(), 1);
    }
    #[tokio::test]
    async fn lossless_preview_preserves_every_rgb_pixel_with_a_separate_cache_entry() {
        let image = Arc::new(image::RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb([(x * 3) as u8, (y * 7) as u8, (x * y) as u8])
        }));
        let (_tx, rx) = tokio::sync::watch::channel(image.clone());
        let mut cache = PreviewCache::default();
        let jpeg = cache.response(&rx, None, SnapshotFormat::Jpeg).await;
        assert_eq!(jpeg.headers()["content-type"], "image/jpeg");
        let png = cache.response(&rx, None, SnapshotFormat::Png).await;
        assert_eq!(png.headers()["content-type"], "image/png");
        let bytes = axum::body::to_bytes(png.into_body(), 64 * 1024)
            .await
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(decoded, *image);
        assert_eq!(cache.snapshots.len(), 2);
    }

    #[tokio::test]
    async fn jpeg_preview_preserves_native_detail_and_never_upscales() {
        for (width, height) in [(1920, 1080), (1080, 1920), (64, 32)] {
            let image = image::RgbImage::from_fn(width, height, |x, y| {
                let value = if (x / 3 + y / 3) % 2 == 0 { 32 } else { 224 };
                image::Rgb([value; 3])
            });
            let response = image_response(Some(Arc::new(image.clone())), None).await;
            assert_eq!(response.headers()["x-frame-width"], width.to_string());
            let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
                .await
                .unwrap();
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
            assert_eq!(decoded.dimensions(), (width, height));
            let error: f64 = image
                .as_raw()
                .iter()
                .zip(decoded.as_raw())
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum::<f64>()
                / image.as_raw().len() as f64;
            assert!(error < 25., "fine detail lost: MSE={error}");
        }
    }
}
