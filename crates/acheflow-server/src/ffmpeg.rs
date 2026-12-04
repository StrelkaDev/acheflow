use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use acheflow_media_api::{Encoder, MediaCapabilities, MediaType, valid_encoder_name};
use axum::{Json, extract::State, http::header, response::IntoResponse};
use tokio::{process::Command, sync::Mutex};

pub type CapabilityState = Arc<Mutex<MediaCapabilities>>;

pub async fn get(State(state): State<CapabilityState>) -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.lock().await.clone()),
    )
}

pub async fn refresh(State(state): State<CapabilityState>) -> Json<MediaCapabilities> {
    // Serialize scans: repeated refreshes must not launch a process storm.
    let mut cached = state.lock().await;
    *cached = discover().await;
    Json(cached.clone())
}

pub async fn discover() -> MediaCapabilities {
    let executable = executable();
    match scan(&executable).await {
        Ok(mut capabilities) => {
            if !capabilities.srt_input {
                capabilities.srt_input = srt_fallback(&executable).await.is_some();
            }
            capabilities
        }
        Err(error) => MediaCapabilities {
            error: Some(error),
            ..Default::default()
        },
    }
}

#[cfg(target_os = "macos")]
const HOMEBREW_FFMPEG_FULL: [&str; 2] = [
    "/opt/homebrew/opt/ffmpeg-full/bin/ffmpeg",
    "/usr/local/opt/ffmpeg-full/bin/ffmpeg",
];

pub(crate) fn executable() -> PathBuf {
    if let Some(path) = std::env::var_os("ACHEFLOW_FFMPEG") {
        return path.into();
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(path) = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|p| p.join(name))
            .find(|p| p.is_file())
    }) {
        return path;
    }
    #[cfg(target_os = "macos")]
    for path in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .into_iter()
        .chain(HOMEBREW_FFMPEG_FULL)
    {
        if std::path::Path::new(path).is_file() {
            return path.into();
        }
    }
    name.into()
}

pub(crate) async fn srt_executable() -> Option<PathBuf> {
    let primary = executable();
    if supports_srt(&primary).await {
        return Some(primary);
    }
    srt_fallback(&primary).await
}

async fn supports_srt(executable: &Path) -> bool {
    output(executable, &["-protocols"])
        .await
        .is_ok_and(|protocols| has_protocol(&protocols, "Input:", "srt"))
}

async fn srt_fallback(primary: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if std::env::var_os("ACHEFLOW_FFMPEG").is_none() {
        for candidate in HOMEBREW_FFMPEG_FULL.into_iter().map(Path::new) {
            if candidate != primary && candidate.is_file() && supports_srt(candidate).await {
                return Some(candidate.to_owned());
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = primary;
    None
}

async fn output(executable: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(executable);
    command
        .args(["-hide_banner", "-nostdin"])
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "FFmpeg discovery timed out".to_owned())?
        .map_err(|e| {
            format!("Cannot run FFmpeg: {e}. Install FFmpeg or set ACHEFLOW_FFMPEG on the server.")
        })?;
    if !output.status.success() {
        return Err(format!(
            "FFmpeg discovery failed: {}",
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(400)
                .collect::<String>()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("Invalid FFmpeg response: {e}"))
}

pub(crate) async fn scan(executable: &std::path::Path) -> Result<MediaCapabilities, String> {
    let version = output(executable, &["-version"]).await?;
    let version = version
        .lines()
        .next()
        .filter(|l| l.starts_with("ffmpeg version "))
        .ok_or("Unexpected FFmpeg version response")?
        .to_owned();
    let mut encoders = parse_encoders(&output(executable, &["-encoders"]).await?);
    if encoders.is_empty() {
        return Err("FFmpeg returned no encoders".into());
    }
    for encoder in encoders
        .iter_mut()
        .filter(|e| e.media_type == MediaType::Video)
    {
        let help = output(executable, &["-h", &format!("encoder={}", encoder.name)]).await?;
        encoder.hardware = hardware_encoder_help(&help);
        encoder.accepts_yuv420p = help.lines().find_map(|line| {
            line.trim()
                .strip_prefix("Supported pixel formats:")
                .map(|formats| formats.split_whitespace().any(|format| format == "yuv420p"))
        });
    }
    let protocols = output(executable, &["-protocols"]).await?;
    let muxers = output(executable, &["-muxers"]).await?;
    let enhanced_rtmp = version
        .strip_prefix("ffmpeg version ")
        .and_then(|s| s.trim_start_matches('n').split('.').next())
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|major| major >= 7);
    Ok(MediaCapabilities {
        available: true,
        version: Some(version),
        encoders,
        rtmp_output: has_protocol(&protocols, "Output:", "rtmp"),
        srt_input: has_protocol(&protocols, "Input:", "srt"),
        srt_output: has_protocol(&protocols, "Output:", "srt") && has_muxer(&muxers, "mpegts"),
        flv_muxer: has_muxer(&muxers, "flv"),
        enhanced_rtmp,
        error: None,
    })
}

fn has_muxer(list: &str, muxer: &str) -> bool {
    list.lines().any(|line| {
        let mut parts = line.split_whitespace();
        let flags = parts.next().unwrap_or("");
        let formats = parts.next().unwrap_or("");
        flags.contains('E') && formats.split(',').any(|format| format == muxer)
    })
}

fn has_protocol(list: &str, section: &str, protocol: &str) -> bool {
    list.lines()
        .map(str::trim)
        .skip_while(|line| *line != section)
        .skip(1)
        .take_while(|line| !line.ends_with(':'))
        .any(|line| line == protocol)
}

fn hardware_encoder_help(help: &str) -> bool {
    help.lines().any(|line| {
        let line = line.trim();
        if let Some(flags) = line.strip_prefix("General capabilities:") {
            flags
                .split_whitespace()
                .any(|f| matches!(f, "hardware" | "hybrid"))
        } else if let Some(devices) = line.strip_prefix("Supported hardware devices:") {
            devices.split_whitespace().any(|d| d != "none")
        } else {
            false
        }
    })
}

fn parse_encoders(output: &str) -> Vec<Encoder> {
    let mut encoders = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some((flags, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if flags.len() != 6 || !flags.bytes().all(|c| b"VAS.FSXBD".contains(&c)) {
            continue;
        }
        let media_type = match flags.as_bytes()[0] {
            b'V' => MediaType::Video,
            b'A' => MediaType::Audio,
            b'S' => MediaType::Subtitle,
            _ => continue,
        };
        let rest = rest.trim_start();
        let Some((name, description)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        if !valid_encoder_name(name) {
            continue;
        }
        let description = description.trim();
        let codec = description
            .rsplit_once("(codec ")
            .and_then(|(_, s)| s.strip_suffix(')'))
            .unwrap_or(name);
        if !valid_encoder_name(codec) {
            continue;
        }
        encoders.push(Encoder {
            name: name.into(),
            codec: codec.into(),
            media_type,
            description: description.into(),
            experimental: flags.as_bytes()[3] == b'X',
            hardware: false,
            accepts_yuv420p: None,
        });
    }
    encoders.sort_by(|a, b| a.name.cmp(&b.name));
    encoders.dedup_by(|a, b| a.name == b.name);
    encoders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_support_requires_the_exact_input_protocol() {
        assert!(has_protocol(
            "Input:\n  rtmp\n  srt\nOutput:\n  rtmp",
            "Input:",
            "srt"
        ));
        assert!(!has_protocol(
            "Input:\n  srtp\nOutput:\n  srt",
            "Input:",
            "srt"
        ));
    }
    #[test]
    fn hardware_detection_uses_encoder_capabilities_not_description() {
        assert!(hardware_encoder_help(
            "General capabilities: dr1 delay hybrid\nSupported hardware devices: videotoolbox"
        ));
        assert!(hardware_encoder_help(
            "General capabilities: delay hardware"
        ));
        assert!(hardware_encoder_help("Supported hardware devices: cuda"));
        assert!(!hardware_encoder_help(
            "Encoder libx264 [software, hardware optimized]\nGeneral capabilities: dr1 delay threads"
        ));
        assert!(!hardware_encoder_help("Supported hardware devices: none"));
    }
    #[test]
    fn parses_encoder_families_and_ignores_legends_and_malformed_rows() {
        let encoders = parse_encoders(
            "Encoders:\n V..... = Video\n V....D libx264 libx264 AVC (codec h264)\n V....D h264_videotoolbox VideoToolbox H.264 Encoder (codec h264)\n A....D aac AAC (Advanced Audio Coding)\n A..X.. opus Opus\n S..... srt SubRip subtitle (codec subrip)\n bad-data\n V..... -bad invalid\n",
        );
        assert_eq!(encoders.len(), 5);
        assert_eq!(
            encoders.iter().find(|e| e.name == "libx264").unwrap().codec,
            "h264"
        );
        assert_eq!(
            encoders
                .iter()
                .find(|e| e.name == "aac")
                .unwrap()
                .media_type,
            MediaType::Audio
        );
        assert!(
            encoders
                .iter()
                .find(|e| e.name == "opus")
                .unwrap()
                .experimental
        );
        assert_eq!(
            encoders.iter().find(|e| e.name == "srt").unwrap().codec,
            "subrip"
        );
    }
    #[tokio::test]
    async fn missing_binary_is_an_explicit_error_not_a_fake_codec_list() {
        assert!(
            scan(std::path::Path::new("/nonexistent/acheflow-ffmpeg-test"))
                .await
                .unwrap_err()
                .contains("Cannot run FFmpeg")
        );
    }
    #[tokio::test]
    #[ignore = "requires an installed FFmpeg; run explicitly on the integration host"]
    async fn installed_ffmpeg_reports_video_audio_and_rtmp() {
        let caps = scan(&executable()).await.unwrap();
        assert!(caps.rtmp_output && caps.flv_muxer);
        assert!(caps.video_encoders("h264").next().is_some());
        assert!(
            caps.encoders
                .iter()
                .any(|e| e.media_type == MediaType::Audio && e.codec == "aac")
        );
        println!(
            "{}: {} encoders, RTMP profiles {:?}",
            caps.version.as_deref().unwrap(),
            caps.encoders.len(),
            caps.rtmp_codecs()
        );
    }
}
