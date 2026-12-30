use crate::live::RuntimeState;
use std::{
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::OwnedSemaphorePermit,
};

const MAX_BOX: usize = 32 * 1024 * 1024;
static NEXT_SEGMENT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Default)]
pub(super) struct Preview(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    segment: Option<Segment>,
    progress: Option<Instant>,
    first_id: Option<u64>,
}

#[derive(Clone)]
pub(super) struct Segment {
    id: u64,
    bytes: Bytes,
    captured_at: Instant,
    duration: Duration,
    reduced: Arc<Mutex<Option<Bytes>>>,
}

impl Preview {
    pub(super) fn clear(&self) {
        *self.0.lock().unwrap() = State::default();
    }

    pub(super) fn forwarded(&self) {
        self.0.lock().unwrap().progress = Some(Instant::now());
    }

    pub(super) fn stalled(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .progress
            .is_some_and(|at| at.elapsed() > Duration::from_secs(3))
    }

    pub(super) fn segment(&self, after: Option<u64>) -> Option<Segment> {
        self.0
            .lock()
            .unwrap()
            .segment
            .as_ref()
            .filter(|segment| after != Some(segment.id))
            .cloned()
    }

    pub(super) fn current(&self, id: u64) -> bool {
        let state = self.0.lock().unwrap();
        state.first_id.is_some_and(|first| first <= id)
            && state
                .segment
                .as_ref()
                .is_some_and(|segment| segment.id >= id)
    }

    pub(super) async fn remux(
        &self,
        mut source: impl AsyncRead + Unpin,
        executable: &Path,
        muxer: &str,
    ) {
        let process = tokio::process::Command::new(executable)
            .args([
                "-hide_banner",
                "-nostdin",
                "-loglevel",
                "quiet",
                "-protocol_whitelist",
                "pipe",
                "-max_alloc",
                "67108864",
                "-probesize",
                "65536",
                "-analyzeduration",
                "500000",
                "-f",
                muxer,
                "-i",
                "pipe:0",
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-movflags",
                "+empty_moov+frag_keyframe+default_base_moof+skip_trailer",
                "-flush_packets",
                "1",
                "-f",
                "mp4",
                "pipe:1",
            ])
            .env_remove("FFREPORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        if let Ok(mut process) = process {
            let mut input = process.stdin.take().expect("piped preview input");
            let output = process.stdout.take().expect("piped preview output");
            let feed = async {
                let _ = tokio::io::copy(&mut source, &mut input).await;
                drop(input);
            };
            tokio::join!(feed, self.receive(output));
            let _ = process.wait().await;
        }
        let _ = tokio::io::copy(&mut source, &mut tokio::io::sink()).await;
    }

    async fn receive(&self, mut source: impl AsyncRead + Unpin) {
        let mut init = Vec::new();
        let mut fragment = Vec::new();
        while let Ok((kind, bytes)) = read_box(&mut source).await {
            match &kind {
                b"ftyp" => init = bytes,
                b"moov" if !init.is_empty() => init.extend(bytes),
                b"moof" => {
                    fragment = bytes;
                    // Each response is played as its own clip.
                    reset_decode_time(&mut fragment[8..]);
                }
                b"mdat" if !init.is_empty() && !fragment.is_empty() => {
                    let mut clip = Vec::with_capacity(init.len() + fragment.len() + bytes.len());
                    clip.extend_from_slice(&init);
                    clip.append(&mut fragment);
                    clip.extend(bytes);
                    let mut state = self.0.lock().unwrap();
                    let captured_at = Instant::now();
                    let duration = state
                        .segment
                        .as_ref()
                        .map_or(Duration::from_secs(2), |last| {
                            captured_at
                                .duration_since(last.captured_at)
                                .clamp(Duration::from_millis(250), Duration::from_secs(5))
                        });
                    let segment = Segment {
                        captured_at,
                        duration,
                        reduced: Default::default(),
                        id: NEXT_SEGMENT.fetch_add(1, Ordering::Relaxed),
                        bytes: clip.into(),
                    };
                    state.first_id.get_or_insert(segment.id);
                    state.segment = Some(segment);
                }
                _ => {}
            }
        }
        // Keep draining on a malformed or oversized fragment so forwarding never
        // waits for a preview consumer. The next publisher starts a fresh parser.
        self.0.lock().unwrap().segment = None;
        let _ = tokio::io::copy(&mut source, &mut tokio::io::sink()).await;
    }
}

impl Segment {
    pub(super) async fn response(
        self,
        runtime: RuntimeState,
        preview: Preview,
        reduced: bool,
        egress_limit_bps: Option<u64>,
        permit: OwnedSemaphorePermit,
    ) -> Response {
        if preview.stalled() {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        let reduced_clip = if reduced {
            self.reduced(&runtime).await
        } else {
            None
        };
        let quality = if reduced_clip.is_some() {
            "reduced"
        } else if reduced {
            "original-fallback"
        } else {
            "original"
        };
        let bytes = reduced_clip.unwrap_or(self.bytes);
        if !preview.current(self.id) {
            return StatusCode::NO_CONTENT.into_response();
        }
        let rate = if let Some(limit) = egress_limit_bps {
            let Some(used) = runtime.monitor.egress_bps() else {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            };
            let headroom = (limit / 5 * 4).saturating_sub(used);
            let needed = (bytes.len() as f64 * 8. / self.duration.as_secs_f64()) as u64;
            if headroom < needed {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
            Some(headroom)
        } else {
            None
        };
        let len = bytes.len();
        let id = self.id;
        let body = Body::from_stream(futures_util::stream::unfold(
            (bytes, 0usize, permit),
            move |(bytes, start, permit)| {
                let preview = preview.clone();
                let runtime = runtime.clone();
                async move {
                    if start >= bytes.len() {
                        return None;
                    }
                    let saturated = egress_limit_bps.is_some_and(|limit| {
                        runtime
                            .monitor
                            .egress_bps()
                            .is_none_or(|used| used >= limit / 20 * 19)
                    });
                    if saturated || preview.stalled() || !preview.current(id) {
                        return Some((
                            Err(std::io::Error::other("Relay output needs bandwidth")),
                            (bytes, usize::MAX, permit),
                        ));
                    }
                    let end = (start + 32 * 1024).min(bytes.len());
                    if let Some(rate) = rate {
                        tokio::time::sleep(Duration::from_secs_f64(
                            (end - start) as f64 * 8. / rate as f64,
                        ))
                        .await;
                    }
                    Some((Ok(bytes.slice(start..end)), (bytes, end, permit)))
                }
            },
        ));
        (
            [
                (header::CONTENT_TYPE, "video/mp4".to_owned()),
                (header::CACHE_CONTROL, "no-store".to_owned()),
                (header::CONTENT_LENGTH, len.to_string()),
                (
                    header::HeaderName::from_static("x-acheflow-preview-quality"),
                    quality.to_owned(),
                ),
                (
                    header::HeaderName::from_static("x-acheflow-segment"),
                    self.id.to_string(),
                ),
            ],
            body,
        )
            .into_response()
    }

    async fn reduced(&self, runtime: &RuntimeState) -> Option<Bytes> {
        let cached = self.reduced.lock().unwrap().clone();
        if cached.is_some() {
            return cached;
        }
        if !has_encoding_headroom(runtime) {
            return None;
        }
        let mut demand = crate::media_capacity::Demand::default();
        demand.transcode(
            &acheflow_media_api::workspace::Resolution {
                width: 640,
                height: 640,
            },
            15,
        );
        let _reservation = demand.reserve().ok()?;
        let mut process = tokio::process::Command::new(crate::ffmpeg::executable())
            .args([
                "-hide_banner", "-nostdin", "-loglevel", "quiet", "-protocol_whitelist", "pipe",
                "-max_alloc", "67108864", "-threads", "1", "-f", "mp4", "-i", "pipe:0",
                "-an", "-filter_threads", "1", "-vf", "fps=15,scale=w='min(iw,640)':h='min(ih,640)':force_original_aspect_ratio=decrease:force_divisible_by=2",
                "-threads", "1", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                "-b:v", "500k", "-maxrate", "650k", "-bufsize", "650k",
                "-t", "12", "-fs", "2097152", "-movflags", "+empty_moov+frag_keyframe+default_base_moof",
                "-f", "mp4", "pipe:1",
            ])
            .env_remove("FFREPORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn().ok()?;
        let mut stdin = process.stdin.take()?;
        let output = async {
            let bytes = &self.bytes;
            let feed = async move { stdin.write_all(bytes).await };
            let (fed, output) = tokio::join!(feed, process.wait_with_output());
            fed.ok()?;
            output.ok()
        };
        tokio::pin!(output);
        let deadline = tokio::time::sleep(Duration::from_secs(3));
        tokio::pin!(deadline);
        let output = loop {
            tokio::select! {
                result = &mut output => break result?,
                _ = &mut deadline => return None,
                _ = tokio::time::sleep(Duration::from_millis(250)) => {
                    if !has_encoding_headroom(runtime) {
                        return None;
                    }
                }
            }
        };
        if !output.status.success() || !output.stdout.windows(4).any(|window| window == b"mdat") {
            return None;
        }
        let bytes: Bytes = output.stdout.into();
        *self.reduced.lock().unwrap() = Some(bytes.clone());
        Some(bytes)
    }
}

fn has_encoding_headroom(runtime: &RuntimeState) -> bool {
    let cores = std::thread::available_parallelism().map_or(1, |value| value.get());
    runtime.monitor.latest().is_some_and(|sample| {
        cores >= 2
            && crate::control::now_ms().saturating_sub(sample.time_ms) < 1500
            && f64::from(100. - sample.cpu_percent) * cores as f64 > 150.
            && sample.ram_total_bytes.saturating_sub(sample.ram_used_bytes) > 160 * 1024 * 1024
            && sample.busiest_gpu_percent.is_none_or(|load| load < 90.)
    })
}

async fn read_box(source: &mut (impl AsyncRead + Unpin)) -> std::io::Result<([u8; 4], Vec<u8>)> {
    let mut header = [0; 8];
    source.read_exact(&mut header).await?;
    let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    if !(header.len()..=MAX_BOX).contains(&size) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    bytes[..8].copy_from_slice(&header);
    source.read_exact(&mut bytes[8..]).await?;
    Ok((header[4..].try_into().unwrap(), bytes))
}

fn reset_decode_time(mut boxes: &mut [u8]) {
    while boxes.len() >= 8 {
        let size = u32::from_be_bytes(boxes[..4].try_into().unwrap()) as usize;
        if !(8..=boxes.len()).contains(&size) {
            break;
        }
        let (atom, rest) = boxes.split_at_mut(size);
        match &atom[4..8] {
            b"traf" => reset_decode_time(&mut atom[8..]),
            b"tfdt" if atom.len() >= 16 => {
                let timestamp_end = if atom[8] == 1 { 20 } else { 16 };
                if let Some(timestamp) = atom.get_mut(12..timestamp_end) {
                    timestamp.fill(0);
                }
            }
            _ => {}
        }
        boxes = rest;
    }
}
