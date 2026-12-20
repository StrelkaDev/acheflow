use super::*;

pub(crate) fn video_input(spec: &VideoSpec) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(crate::ffmpeg::executable());
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-nostdin",
            "-thread_queue_size",
            "8",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-video_size",
        ])
        .arg(format!("{}x{}", spec.base.width, spec.base.height))
        .arg("-framerate")
        .arg(spec.fps.to_string())
        .args(["-i", "pipe:0"]);
    command
}

pub(crate) fn configure_video_output(
    command: &mut tokio::process::Command,
    output: &Output,
    encoder: &str,
    fps: u32,
) -> Result<(), String> {
    command.args(video_encoding_args(
        &output.resolution,
        encoder,
        fps,
        output.bitrate_mode,
        output.bitrate_kbps,
        output.keyframe_interval_secs,
    )?);
    Ok(())
}

pub(crate) fn video_encoding_args(
    resolution: &Resolution,
    encoder: &str,
    fps: u32,
    bitrate_mode: BitrateMode,
    bitrate_kbps: u32,
    keyframe_interval_secs: u32,
) -> Result<Vec<String>, String> {
    let mut args = vec![
        "-vf".into(),
        format!("scale={}:{}", resolution.width, resolution.height),
        "-c:v".into(),
        encoder.into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ];
    args.extend(rate_control(encoder, bitrate_mode, bitrate_kbps));
    args.extend(keyframe_options(fps, keyframe_interval_secs));
    args.extend(stream_encoder_options(
        encoder,
        resolution,
        fps,
        bitrate_kbps,
    )?);
    Ok(args)
}

pub(crate) fn validate_video_config(
    output: &Output,
    fps: u32,
    capabilities: &MediaCapabilities,
) -> Result<(), String> {
    let encoder = capabilities.resolve_video_encoder(&output.codec, output.encoder.as_deref())?;
    stream_encoder_options(&encoder.name, &output.resolution, fps, output.bitrate_kbps)?;
    Ok(())
}

pub(crate) fn destination_url(output: &Output) -> Result<String, String> {
    let label = output.protocol.label();
    let invalid = || format!("Invalid {label} output URL");
    let mut url = url::Url::parse(&output.url).map_err(|_| invalid())?;
    if url.host_str().is_none()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    match output.protocol {
        OutputProtocol::Rtmp => {
            if url.scheme() != "rtmp" || url.query().is_some() {
                return Err(invalid());
            }
            if output.key.len() > 256 || output.key.chars().any(char::is_control) {
                return Err("Invalid RTMP output key".into());
            }
            Ok(format!(
                "{}/{}",
                output.url.trim_end_matches('/'),
                output.key
            ))
        }
        OutputProtocol::Srt => {
            if url.scheme() != "srt"
                || url.port().is_none_or(|port| port == 0)
                || !matches!(url.path(), "" | "/")
            {
                return Err(invalid());
            }
            let mut seen = std::collections::HashSet::new();
            for (name, value) in url.query_pairs() {
                let valid = match name.as_ref() {
                    "mode" => value == "caller",
                    "transtype" => value == "live",
                    "latency" => value.parse::<u64>().is_ok(),
                    "streamid" => {
                        !value.is_empty()
                            && value.len() <= 512
                            && !value.chars().any(char::is_control)
                    }
                    _ => false,
                };
                if !valid || !seen.insert(name) {
                    return Err("SRT URL accepts caller mode, live transport, latency in microseconds and a stream ID".into());
                }
            }
            let add_mode = !seen.contains("mode");
            let add_transport = !seen.contains("transtype");
            drop(seen);
            let mut options = url.query_pairs_mut();
            if add_mode {
                options.append_pair("mode", "caller");
            }
            if add_transport {
                options.append_pair("transtype", "live");
            }
            if !output.key.is_empty() {
                if !(10..=79).contains(&output.key.len())
                    || !output
                        .key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                {
                    return Err("SRT output passphrase must have 10–79 URL-safe characters (letters, digits, _ or -)".into());
                }
                options
                    .append_pair("passphrase", &output.key)
                    .append_pair("pbkeylen", "16");
            }
            drop(options);
            Ok(url.into())
        }
    }
}

pub(crate) fn configure_muxer(command: &mut tokio::process::Command, protocol: OutputProtocol) {
    if protocol == OutputProtocol::Rtmp {
        command.args(["-flvflags", "no_duration_filesize"]);
    }
    command.args(["-f", protocol.muxer()]);
}

// A GOP size is only an encoder limit. Also request keyframes on the media
// timeline so scene decisions do not move the periodic keyframes.
// https://ffmpeg.org/ffmpeg.html#Advanced-Video-options
pub(super) fn keyframe_options(fps: u32, seconds: u32) -> [String; 4] {
    [
        "-g".into(),
        (fps * seconds).to_string(),
        "-force_key_frames:v".into(),
        format!("expr:gte(t,n_forced*{seconds})"),
    ]
}

// Encoder-specific switches select actual rate control rather than only a ceiling.
pub(super) fn rate_control(encoder: &str, mode: BitrateMode, kbps: u32) -> Vec<String> {
    if mode == BitrateMode::Cbr && encoder.ends_with("_videotoolbox") {
        // FFmpeg maps maxrate to DataRateLimits after ConstantBitRate. Setting
        // both overrides strict CBR on Apple Silicon, even for static video.
        return vec![
            "-b:v".into(),
            format!("{kbps}k"),
            "-constant_bit_rate".into(),
            "1".into(),
        ];
    }
    if encoder == "libsvtav1" && mode == BitrateMode::Vbr {
        // SVT-AV1 accepts a maximum bitrate only with CRF. Supplying equal
        // target and maximum bitrates selects CBR in the FFmpeg wrapper.
        return vec![
            "-b:v".into(),
            "0".into(),
            "-crf".into(),
            "35".into(),
            "-maxrate".into(),
            format!("{kbps}k"),
        ];
    }
    let mut args = vec![
        "-b:v".into(),
        format!("{kbps}k"),
        "-maxrate".into(),
        format!("{kbps}k"),
        "-bufsize".into(),
        format!("{}k", kbps * 2),
    ];
    if mode == BitrateMode::Cbr {
        args.extend(["-minrate".into(), format!("{kbps}k")]);
    }
    let cbr = mode == BitrateMode::Cbr;
    match encoder {
        "libx264" | "libx264rgb" if cbr => {
            args.extend(["-x264-params".into(), "nal-hrd=cbr:force-cfr=1".into()])
        }
        "libx265" => args.extend([
            "-x265-params".into(),
            if cbr {
                "log-level=error:strict-cbr=1:hrd=1"
            } else {
                "log-level=error"
            }
            .into(),
        ]),
        name if name.ends_with("_videotoolbox") => {
            args.extend(["-constant_bit_rate".into(), u8::from(cbr).to_string()])
        }
        name if name.ends_with("_nvenc") => {
            args.extend(["-rc".into(), if cbr { "cbr" } else { "vbr" }.into()])
        }
        name if name.ends_with("_amf") => {
            args.extend(["-rc".into(), if cbr { "cbr" } else { "vbr_peak" }.into()])
        }
        _ => {}
    }
    args
}

pub(super) fn encoder_options(encoder: &str) -> &'static [&'static str] {
    match encoder {
        "libx264" | "libx264rgb" => &["-preset", "veryfast", "-tune", "zerolatency"],
        "libx265" => &["-preset", "ultrafast"],
        "libsvtav1" => &["-preset", "12", "-svtav1-params", "pred-struct=1"],
        "libvpx-vp9" => &["-deadline", "realtime", "-cpu-used", "8"],
        // FFmpeg VideoToolbox can use a software implementation. Require hardware.
        // https://github.com/FFmpeg/FFmpeg/blob/n9.0/libavcodec/videotoolboxenc.c
        name if name.ends_with("_videotoolbox") => {
            &["-realtime", "1", "-allow_sw", "0", "-require_sw", "0"]
        }
        // https://ffmpeg.org/doxygen/9.0/mfenc_8c.html
        name if name.ends_with("_mf") => &["-hw_encoding", "1"],
        _ => &[],
    }
}
pub(super) fn stream_encoder_options(
    encoder: &str,
    size: &Resolution,
    fps: u32,
    kbps: u32,
) -> Result<Vec<String>, String> {
    let mut options: Vec<String> = encoder_options(encoder)
        .iter()
        .map(|s| (*s).into())
        .collect();
    if encoder == "h264_videotoolbox" {
        // VideoToolbox AutoLevel can declare 4.0 even for 1080p60. Select a
        // supported High-profile level using H.264 frame, rate and bitrate limits.
        // https://github.com/FFmpeg/FFmpeg/blob/n9.0/libavcodec/h264_levels.c
        let width = u64::from(size.width).div_ceil(16);
        let height = u64::from(size.height).div_ceil(16);
        let blocks = width * height;
        let level = [
            ("4.0", 8192, 245_760, 25_000),
            ("4.1", 8192, 245_760, 62_500),
            ("4.2", 8704, 522_240, 62_500),
            ("5.1", 36_864, 983_040, 300_000),
            ("5.2", 36_864, 2_073_600, 300_000),
        ]
        .into_iter()
        .find(|(_, max_frame, max_rate, max_kbps)| {
            blocks <= *max_frame
                && width * width <= max_frame * 8
                && height * height <= max_frame * 8
                && blocks * u64::from(fps) <= *max_rate
                && kbps <= *max_kbps
        })
        .map(|(level, ..)| level)
        .ok_or("Output exceeds supported VideoToolbox H.264 levels; reduce resolution or FPS")?;
        options.extend([
            "-profile:v".into(),
            "high".into(),
            "-level:v".into(),
            level.into(),
        ]);
    }
    Ok(options)
}
