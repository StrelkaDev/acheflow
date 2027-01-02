use crate::audio_mixer::PcmBlock;
use acheflow_media_api::{
    MediaCapabilities,
    audio::AUDIO_SAMPLES,
    live::{OutputState, OutputStatus},
    workspace::{BitrateMode, Output, OutputProtocol, Resolution},
};
use image::RgbImage;
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::{broadcast, oneshot, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

mod diagnostics;
mod encoder;
mod power;
mod transport;

use diagnostics::*;
pub(crate) use encoder::*;
use transport::*;

const PCM_BLOCK_BYTES: usize = AUDIO_SAMPLES * size_of::<i16>();
const MAX_AUDIO_GAP_BLOCKS: u64 = 8;
const VIDEO_CATCH_UP: Duration = Duration::from_millis(160);
const VIDEO_STARTUP_CATCH_UP: Duration = Duration::from_millis(300);
const RECONNECT_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const STABLE_OUTPUT_SECONDS: u64 = 30;
static AUDIO_GAP_SILENCE: [u8; PCM_BLOCK_BYTES * MAX_AUDIO_GAP_BLOCKS as usize] =
    [0; PCM_BLOCK_BYTES * MAX_AUDIO_GAP_BLOCKS as usize];

#[derive(Clone)]
pub struct RenderedVideo {
    pub image: Arc<RgbImage>,
    pub rendered_at: std::time::Instant,
}

#[derive(Clone)]
pub struct VideoSpec {
    pub base: Resolution,
    pub fps: u32,
    #[cfg(test)]
    pub orientation: acheflow_media_api::workspace::Orientation,
}

pub async fn start(
    output: Output,
    spec: VideoSpec,
    caps: &MediaCapabilities,
    video: watch::Receiver<RenderedVideo>,
    audio: broadcast::Sender<Arc<PcmBlock>>,
    status: Arc<Mutex<OutputStatus>>,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, String> {
    let selected = caps.resolve_video_encoder(&output.codec, output.encoder.as_deref())?;
    let encoder = selected.name.clone();
    {
        let mut status = status.lock().unwrap();
        status.encoder = Some(encoder.clone());
        status.hardware = selected.hardware;
    }
    let reservation =
        crate::media_capacity::Demand::encode(&output.resolution, spec.fps).reserve()?;
    let mut attempt = prepare_attempt(
        &output,
        &spec,
        &encoder,
        video.clone(),
        audio.subscribe(),
        status.clone(),
        cancel.clone(),
    )
    .await?;
    Ok(tokio::spawn(async move {
        let _reservation = reservation;
        // Keep the host awake across reconnect delays, until this output exits or is aborted.
        let _awake = power::prevent_idle_sleep();
        let mut retries = 0;
        loop {
            let Some(failure) = attempt.await else { break };
            if cancel.is_cancelled() {
                break;
            }
            {
                let mut output_status = status.lock().unwrap();
                if output_status.frames >= u64::from(spec.fps) * STABLE_OUTPUT_SECONDS {
                    retries = 0;
                }
                output_status.bitrate_kbps = 0.;
                output_status.encoding_fps = None;
                output_status.realtime_speed = None;
                output_status.track_timing = None;
                if !failure.retryable || retries == RECONNECT_DELAYS.len() {
                    output_status.state = OutputState::Failed;
                    output_status.reconnect_attempt = None;
                    output_status.error = Some(if failure.retryable {
                        format!("Reconnect attempts exhausted: {}", failure.message)
                    } else {
                        failure.message
                    });
                    return;
                }
                output_status.state = OutputState::Starting;
                output_status.reconnect_attempt = Some(retries as u8 + 1);
                output_status.error = Some(failure.message);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(RECONNECT_DELAYS[retries]) => {}
            }
            retries += 1;
            {
                let mut status = status.lock().unwrap();
                status.frames = 0;
                status.sent_bytes = 0;
                status.reconnects = status.reconnects.saturating_add(1);
            }
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                next = prepare_attempt(
                &output,
                &spec,
                &encoder,
                video.clone(),
                audio.subscribe(),
                status.clone(),
                cancel.clone(),
                ) => next,
            };
            match next {
                Ok(next) => attempt = next,
                Err(error) => {
                    let mut status = status.lock().unwrap();
                    status.state = OutputState::Failed;
                    status.reconnect_attempt = None;
                    status.error = Some(error);
                    return;
                }
            }
        }
        mark_stopped(&mut status.lock().unwrap());
    }))
}

pub(crate) fn mark_stopped(status: &mut OutputStatus) {
    status.state = OutputState::Stopped;
    status.reconnect_attempt = None;
    status.error = None;
    status.bitrate_kbps = 0.;
    status.encoding_fps = None;
    status.realtime_speed = None;
    status.track_timing = None;
}

struct AttemptFailure {
    message: String,
    retryable: bool,
}

async fn prepare_attempt(
    output: &Output,
    spec: &VideoSpec,
    encoder: &str,
    video: watch::Receiver<RenderedVideo>,
    audio: broadcast::Receiver<Arc<PcmBlock>>,
    status: Arc<Mutex<OutputStatus>>,
    cancel: CancellationToken,
) -> Result<impl Future<Output = Option<AttemptFailure>> + use<>, String> {
    let fps = spec.fps;
    #[cfg(test)]
    let orientation = spec.orientation;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Cannot create audio pipe: {e}"))?;
    let audio_url = format!(
        "tcp://{}",
        listener.local_addr().map_err(|e| e.to_string())?
    );
    let destination = output.url.trim_end_matches('/').to_owned();
    let key = output.key.clone();
    let url = destination_url(output)?;
    let mut command = video_input(spec);
    command
        .args([
            "-thread_queue_size",
            "64",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
        ])
        .arg(audio_url)
        .args(["-map", "0:v:0", "-map", "1:a:0"]);
    configure_video_output(&mut command, output, encoder, fps)?;
    command.args([
        "-c:a",
        "aac",
        "-b:a",
        &format!("{}k", output.audio_bitrate_kbps),
        "-ar",
        "48000",
        "-ac",
        "2",
        "-progress",
        "pipe:1",
        "-stats_period",
        "0.5",
        "-rw_timeout",
        "3000000",
    ]);
    let profile = std::env::var_os("ACHEFLOW_ENCODER_PROFILE").is_some_and(|value| value == "1");
    if profile {
        command.args(["-loglevel", "level+info", "-nostats", "-debug_ts"]);
    }
    configure_muxer(&mut command, output.protocol);
    command.arg(&url);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Cannot start output encoder: {e}"))?;
    let stdin = child.stdin.take().ok_or("Missing encoder stdin")?;
    let stdout = child.stdout.take().ok_or("Missing encoder progress pipe")?;
    let stderr = child.stderr.take().ok_or("Missing encoder stderr")?;
    crate::diagnostics::record("info", "output", "Output encoder started");
    Ok(async move {
        let progress = report_progress(stdout, status.clone());
        let errors = read_encoder_errors(
            stderr,
            &url,
            &destination,
            &key,
            profile.then_some(status.clone()),
        );
        let (epoch_tx, epoch_rx) = oneshot::channel();
        tokio::pin!(errors);
        let mut completed_errors = None;
        let (reason, exited, local_failure) = tokio::select! {
            biased;
            _ = cancel.cancelled() => (None, false, false),
            result = child.wait() => (Some(format!("FFmpeg output exited: {result:?}")), true, false),
            diagnostics = &mut errors => {
                completed_errors = Some(diagnostics);
                (Some("FFmpeg output closed its diagnostics pipe".into()), false, false)
            }
            _ = progress => (Some("FFmpeg output closed its progress pipe".into()), false, false),
            error = write_video(stdin, video, fps, epoch_rx, &status, #[cfg(test)] orientation) => (Some(error), false, true),
            error = feed_audio(listener, audio, &cancel, epoch_tx, &status) => (error, false, true),
        };
        if !exited {
            let _ = child.kill().await;
        }
        let diagnostics = match completed_errors {
            Some(diagnostics) => Some(diagnostics),
            None => tokio::time::timeout(Duration::from_millis(250), errors)
                .await
                .ok(),
        };
        if cancel.is_cancelled() {
            return None;
        }
        let reason = reason?;
        let diagnostics = diagnostics.unwrap_or_default();
        let message = diagnostics
            .relevant_error
            .or(diagnostics.last_line.filter(|_| !local_failure))
            .unwrap_or(reason);
        crate::diagnostics::record("error", "output", &message);
        Some(AttemptFailure {
            message,
            retryable: diagnostics.retryable && !diagnostics.permanent,
        })
    })
}

#[cfg(test)]
mod audio_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[cfg(target_os = "macos")]
    #[ignore = "requires FFmpeg, ffprobe and actual VideoToolbox hardware; run explicitly"]
    async fn configured_keyframe_intervals_produce_periodic_keyframes() {
        for encoder in ["libx264", "h264_videotoolbox", "hevc_videotoolbox"] {
            for (fps, seconds) in [(24, 1), (30, 2), (60, 3)] {
                let encoded = tokio::process::Command::new(crate::ffmpeg::executable())
                    .args([
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-nostdin",
                        "-f",
                        "lavfi",
                        "-i",
                    ])
                    .arg(format!("testsrc2=s=320x180:r={fps}"))
                    .args([
                        "-t",
                        &(seconds * 3).to_string(),
                        "-c:v",
                        encoder,
                        "-pix_fmt",
                        "yuv420p",
                    ])
                    .args(rate_control(encoder, BitrateMode::Cbr, 500))
                    .args(
                        stream_encoder_options(
                            encoder,
                            &Resolution {
                                width: 320,
                                height: 180,
                            },
                            fps,
                            500,
                        )
                        .unwrap(),
                    )
                    .args(keyframe_options(fps, seconds))
                    .args([
                        "-movflags",
                        "frag_keyframe+empty_moov",
                        "-f",
                        "mp4",
                        "pipe:1",
                    ])
                    .kill_on_drop(true)
                    .output()
                    .await
                    .unwrap();
                assert!(
                    encoded.status.success(),
                    "{encoder}: {}",
                    String::from_utf8_lossy(&encoded.stderr)
                );
                let mut probe = tokio::process::Command::new("ffprobe")
                    .args([
                        "-v",
                        "error",
                        "-select_streams",
                        "v:0",
                        "-skip_frame",
                        "nokey",
                        "-show_frames",
                        "-show_entries",
                        "frame=best_effort_timestamp_time",
                        "-of",
                        "json",
                        "pipe:0",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                probe
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(&encoded.stdout)
                    .await
                    .unwrap();
                let decoded = probe.wait_with_output().await.unwrap();
                assert!(
                    decoded.status.success(),
                    "{}",
                    String::from_utf8_lossy(&decoded.stderr)
                );
                let json: serde_json::Value = serde_json::from_slice(&decoded.stdout).unwrap();
                let times: Vec<f64> = json["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|frame| {
                        frame["best_effort_timestamp_time"]
                            .as_str()
                            .unwrap()
                            .parse()
                            .unwrap()
                    })
                    .collect();
                let first = times[0];
                for n in 0..3 {
                    let expected = first + f64::from(n * seconds);
                    assert!(
                        times
                            .iter()
                            .any(|t| (t - expected).abs() < 1. / f64::from(fps)),
                        "{encoder} {fps} FPS / {seconds}s: missing keyframe at {expected}; {times:?}"
                    );
                }
                assert!(
                    times
                        .windows(2)
                        .all(|pair| pair[1] - pair[0] <= f64::from(seconds) + 1. / f64::from(fps))
                );
                println!("{encoder} {fps} FPS / {seconds}s: keyframes {times:?}");
            }
        }
    }

    #[test]
    fn videotoolbox_cbr_does_not_override_constant_rate_with_data_rate_limits() {
        for encoder in ["h264_videotoolbox", "hevc_videotoolbox"] {
            let cbr = rate_control(encoder, BitrateMode::Cbr, 9000);
            assert!(cbr.windows(2).any(|p| p == ["-constant_bit_rate", "1"]));
            assert!(cbr.windows(2).any(|p| p == ["-b:v", "9000k"]));
            assert!(
                !cbr.iter()
                    .any(|s| ["-maxrate", "-minrate", "-bufsize"].contains(&s.as_str()))
            );
            let vbr = rate_control(encoder, BitrateMode::Vbr, 9000);
            assert!(vbr.windows(2).any(|p| p == ["-maxrate", "9000k"]));
            assert!(vbr.windows(2).any(|p| p == ["-constant_bit_rate", "0"]));
        }
    }
    #[tokio::test]
    #[cfg(target_os = "macos")]
    #[ignore = "requires actual VideoToolbox hardware; run explicitly"]
    async fn videotoolbox_cbr_keeps_the_requested_rate_on_static_video() {
        for (width, height, fps, kbps) in [(1920, 1080, 60, 9000), (1080, 1920, 30, 8000)] {
            for pattern in ["color=c=red:s", "testsrc2=s"] {
                let result = tokio::process::Command::new(crate::ffmpeg::executable())
                    .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
                    .arg(format!("{pattern}={width}x{height}:r={fps}"))
                    .args(["-t", "8", "-c:v", "h264_videotoolbox"])
                    .args(rate_control("h264_videotoolbox", BitrateMode::Cbr, kbps))
                    .args(
                        stream_encoder_options(
                            "h264_videotoolbox",
                            &Resolution { width, height },
                            fps,
                            kbps,
                        )
                        .unwrap(),
                    )
                    .args(["-f", "h264", "pipe:1"])
                    .kill_on_drop(true)
                    .output()
                    .await
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
                let actual_kbps = result.stdout.len() as f64 * 8. / 8. / 1000.;
                assert!(
                    (0.85..=1.15).contains(&(actual_kbps / f64::from(kbps))),
                    "{pattern} {width}x{height}@{fps}: requested {kbps} kbps, measured {actual_kbps:.0} kbps"
                );
                println!(
                    "{pattern} {width}x{height}@{fps}: requested {kbps} kbps, measured {actual_kbps:.0} kbps"
                );
            }
        }
    }
    #[tokio::test]
    #[cfg(target_os = "macos")]
    #[ignore = "requires actual VideoToolbox hardware; run explicitly"]
    async fn videotoolbox_hd60_declares_a_compatible_h264_level() {
        let size = Resolution {
            width: 1920,
            height: 1080,
        };
        let result = tokio::process::Command::new(crate::ffmpeg::executable())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=1920x1080:r=60",
                "-frames:v",
                "6",
                "-c:v",
                "h264_videotoolbox",
            ])
            .args(rate_control("h264_videotoolbox", BitrateMode::Cbr, 9000))
            .args(stream_encoder_options("h264_videotoolbox", &size, 60, 9000).unwrap())
            .args(["-f", "h264", "pipe:1"])
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let sps = result
            .stdout
            .windows(7)
            .find(|b| b[..3] == [0, 0, 1] && b[3] & 31 == 7)
            .expect("encoded video must include an SPS");
        assert!(
            sps[6] >= 42,
            "1080p60 needs H.264 level 4.2 or higher, got {}",
            sps[6]
        );
    }
    #[test]
    fn videotoolbox_levels_cover_frame_rate_orientation_and_bitrate() {
        for (width, height, fps, kbps, level) in [
            (1920, 1080, 30, 9000, "4.0"),
            (1080, 1920, 30, 8000, "4.0"),
            (1920, 1080, 60, 9000, "4.2"),
            (1080, 1920, 60, 9000, "4.2"),
            (1920, 1080, 30, 30_000, "4.1"),
            (3840, 2160, 30, 30_000, "5.1"),
            (3840, 2160, 60, 40_000, "5.2"),
        ] {
            let options = stream_encoder_options(
                "h264_videotoolbox",
                &Resolution { width, height },
                fps,
                kbps,
            )
            .unwrap();
            assert!(options.windows(2).any(|p| p == ["-level:v", level]));
        }
        let size = Resolution {
            width: 7680,
            height: 4320,
        };
        assert!(stream_encoder_options("h264_videotoolbox", &size, 60, 50_000).is_err());
        assert_eq!(
            stream_encoder_options("libx264", &size, 60, 50_000).unwrap(),
            encoder_options("libx264")
        );
        assert_eq!(
            stream_encoder_options("hevc_videotoolbox", &size, 60, 50_000).unwrap(),
            encoder_options("hevc_videotoolbox")
        );
    }
    #[test]
    fn videotoolbox_is_required_to_use_hardware() {
        for encoder in ["h264_videotoolbox", "hevc_videotoolbox"] {
            let options = encoder_options(encoder);
            assert!(options.windows(2).any(|p| p == ["-allow_sw", "0"]));
            assert!(options.windows(2).any(|p| p == ["-require_sw", "0"]));
        }
        assert!(!encoder_options("libx264").contains(&"-allow_sw"));
    }

    #[tokio::test]
    #[cfg(target_os = "macos")]
    #[ignore = "requires FFmpeg and actual VideoToolbox hardware; run explicitly"]
    async fn installed_hardware_and_software_encoders_produce_real_frames() {
        let caps = crate::ffmpeg::discover().await;
        for name in ["libx264", "h264_videotoolbox", "hevc_videotoolbox"] {
            let codec = if name.starts_with("hevc") {
                "hevc"
            } else {
                "h264"
            };
            let encoder = caps.resolve_video_encoder(codec, Some(name)).unwrap();
            assert_eq!(encoder.hardware, name.ends_with("_videotoolbox"));
            let mut command = tokio::process::Command::new(crate::ffmpeg::executable());
            command
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=red:s=320x180:r=30",
                    "-frames:v",
                    "6",
                    "-c:v",
                    name,
                    "-pix_fmt",
                    "yuv420p",
                    "-b:v",
                    "500k",
                ])
                .args(encoder_options(name))
                .args(["-f", "framecrc", "-"])
                .kill_on_drop(true);
            let result = tokio::time::timeout(Duration::from_secs(20), command.output())
                .await
                .unwrap()
                .unwrap();
            assert!(
                result.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let frames = String::from_utf8_lossy(&result.stdout)
                .lines()
                .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
                .count();
            assert_eq!(frames, 6, "{name} must encode every frame");
            println!(
                "{name}: {} · {frames} encoded frames",
                if encoder.hardware {
                    "Hardware"
                } else {
                    "Software"
                }
            );
        }
    }
}
