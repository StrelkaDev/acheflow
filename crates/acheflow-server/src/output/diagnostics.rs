use super::*;

#[derive(Default)]
pub(super) struct EncoderDiagnostics {
    pub(super) last_line: Option<String>,
    pub(super) relevant_error: Option<String>,
    pub(super) retryable: bool,
    pub(super) permanent: bool,
}

#[derive(Default)]
struct TrackTimings {
    audio: std::collections::VecDeque<(std::time::Instant, PacketTiming)>,
    video: std::collections::VecDeque<(std::time::Instant, PacketTiming)>,
}

struct PacketTiming {
    pipeline_ms: f32,
    encode_ms: Option<f32>,
}

fn packet_timing(line: &str) -> Option<(bool, PacketTiming)> {
    let video = if line.starts_with("[vost#") {
        true
    } else if line.starts_with("[aost#") {
        false
    } else {
        return None;
    };
    let (_, latency) = line
        .split_once("muxer <- ")?
        .1
        .split_once(" latency(total:")?;
    let (pipeline, stages) = latency.split_once("ms")?;
    let pipeline_ms = progress_number(pipeline)?;
    let encode_ms = stages.split(',').find_map(|stage| {
        // "encode-mux" includes more than encoding and cannot substitute for it.
        let (value, _) = stage
            .trim_start()
            .strip_prefix("encode ")?
            .split_once("ms/")?;
        progress_number(value)
    });
    Some((
        video,
        PacketTiming {
            pipeline_ms,
            encode_ms,
        },
    ))
}

#[cfg(test)]
#[test]
fn packet_profile_separates_video_and_audio_and_rejects_combined_encode_mux() {
    let (video, timing) = packet_timing(
        "[vost#0:0/libx264 @ 0x1] [info] muxer <- pts:0 latency(total:12ms, encode 10ms/83%)",
    )
    .unwrap();
    let (audio, combined) = packet_timing(
        "[aost#0:1/aac @ 0x1] [info] muxer <- pts:0 latency(total:2ms, encode-mux: 2ms/100%)",
    )
    .unwrap();
    assert!(video && !audio);
    let now = std::time::Instant::now();
    let mut timings = TrackTimings::default();
    timings.record(video, now, timing);
    timings.record(audio, now, combined);
    let status = timings.status(now);
    let video = status.video.unwrap();
    let audio = status.audio.unwrap();
    assert_eq!(video.pipeline_p95_ms, 12.);
    assert_eq!(video.encode_p95_ms, Some(10.));
    assert_eq!(audio.pipeline_p95_ms, 2.);
    assert_eq!(audio.encode_p95_ms, None);
    assert_eq!(
        timings.status(now + Duration::from_secs(3)),
        Default::default()
    );
}

impl TrackTimings {
    fn record(&mut self, video: bool, now: std::time::Instant, timing: PacketTiming) {
        let points = if video {
            &mut self.video
        } else {
            &mut self.audio
        };
        if points.len() == 256 {
            points.pop_front();
        }
        points.push_back((now, timing));
    }

    fn status(&mut self, now: std::time::Instant) -> acheflow_media_api::live::OutputTrackTiming {
        use acheflow_media_api::live::{OutputTrackTiming, TrackEncodeTiming};
        let summarize =
            |points: &mut std::collections::VecDeque<(std::time::Instant, PacketTiming)>| {
                points.retain(|(at, _)| now.duration_since(*at) <= Duration::from_secs(2));
                let p95 = |mut values: Vec<f32>| {
                    values.sort_unstable_by(f32::total_cmp);
                    values
                        .len()
                        .checked_sub(1)
                        .map(|_| values[(values.len() * 95).div_ceil(100) - 1])
                };
                Some(TrackEncodeTiming {
                    pipeline_p95_ms: p95(points
                        .iter()
                        .map(|(_, timing)| timing.pipeline_ms)
                        .collect())?,
                    encode_p95_ms: p95(points
                        .iter()
                        .filter_map(|(_, timing)| timing.encode_ms)
                        .collect()),
                })
            };
        OutputTrackTiming {
            video: summarize(&mut self.video),
            audio: summarize(&mut self.audio),
        }
    }
}

pub(super) async fn read_encoder_errors(
    stderr: tokio::process::ChildStderr,
    url: &str,
    destination: &str,
    key: &str,
    profile: Option<Arc<Mutex<OutputStatus>>>,
) -> EncoderDiagnostics {
    let mut lines = BufReader::new(stderr).lines();
    let mut diagnostics = EncoderDiagnostics::default();
    let mut timings = TrackTimings::default();
    let mut reported = std::time::Instant::now();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(status) = &profile
            && line.contains("[info]")
        {
            if let Some((video, timing)) = packet_timing(&line) {
                let now = std::time::Instant::now();
                timings.record(video, now, timing);
                if now.duration_since(reported) >= Duration::from_millis(500) {
                    status.lock().unwrap().track_timing = Some(timings.status(now));
                    reported = now;
                }
            }
            // FFmpeg logs all packet tracing and the output URL at info level.
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let mut line = line
            .replace(url, "[destination]")
            .replace(destination, "[destination]");
        if !key.is_empty() {
            line = line.replace(key, "[key]");
        }
        crate::diagnostics::record("error", "output", &line);
        let message: String = line.chars().take(400).collect();
        let lower = line.to_ascii_lowercase();
        if [
            "access denied",
            "authentication",
            "unauthorized",
            "forbidden",
            "invalid stream key",
            "netstream.publish.badname",
            "certificate verify failed",
            "unrecognized option",
            "error while opening encoder",
        ]
        .iter()
        .any(|text| lower.contains(text))
        {
            diagnostics.permanent = true;
            diagnostics.relevant_error = Some(message.clone());
        } else if !diagnostics.permanent
            && [
                "connection refused",
                "connection reset by peer",
                "connection setup failure",
                "connection was broken",
                "connection timed out",
                "operation timed out",
                "network is unreachable",
                "no route to host",
                "temporary failure in name resolution",
                "broken pipe",
            ]
            .iter()
            .any(|text| lower.contains(text))
        {
            diagnostics.retryable = true;
            diagnostics.relevant_error = Some(message.clone());
        }
        diagnostics.last_line = Some(message);
    }
    diagnostics
}

pub(super) async fn report_progress(
    stdout: impl tokio::io::AsyncRead + Unpin,
    status: Arc<Mutex<OutputStatus>>,
) {
    let mut lines = BufReader::new(stdout).lines();
    let mut traffic = crate::traffic::Traffic::default();
    let mut previous_bytes = 0;
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(value) = line.strip_prefix("fps=") {
            status.lock().unwrap().encoding_fps = progress_number(value);
        }
        if let Some(value) = line.strip_prefix("speed=") {
            status.lock().unwrap().realtime_speed =
                value.trim().strip_suffix('x').and_then(progress_number);
        }
        if let Some(bytes) = line
            .strip_prefix("total_size=")
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            traffic.record(bytes.saturating_sub(previous_bytes));
            previous_bytes = bytes;
            let (sent_bytes, bitrate_kbps) = traffic.snapshot();
            let mut status = status.lock().unwrap();
            status.sent_bytes = sent_bytes;
            status.bitrate_kbps = bitrate_kbps;
        }
        if let Some(frames) = line
            .strip_prefix("frame=")
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            let mut status = status.lock().unwrap();
            status.frames = frames;
            if frames > 0 && status.state != OutputState::Failed {
                status.state = OutputState::Streaming;
                status.reconnect_attempt = None;
                status.error = None;
            }
        }
    }
}

pub(super) fn progress_number(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.)
}
