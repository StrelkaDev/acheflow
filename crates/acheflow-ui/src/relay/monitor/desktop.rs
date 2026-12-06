use crate::video_preview::Playback;
use dioxus_native::prelude::*;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const DECODE_ERROR: &str = "The client could not decode this Relay source.";

pub(super) async fn play(
    clip: Vec<u8>,
    configured_path: Option<&str>,
    playback: &mut Playback,
    notice: &mut Signal<Option<&'static str>>,
) -> Result<(), &'static str> {
    let path = configured_path
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("ACHEFLOW_FFMPEG"))
        .unwrap_or_else(|| {
            #[cfg(target_os = "macos")]
            for candidate in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
                if std::path::Path::new(candidate).is_file() {
                    return candidate.into();
                }
            }
            if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            }
            .into()
        });
    let mut decoder = tokio::process::Command::new(path)
        .args([
            "-hide_banner", "-nostdin", "-loglevel", "quiet", "-protocol_whitelist", "pipe",
            "-max_alloc", "67108864", "-threads", "1", "-re", "-f", "mp4", "-i", "pipe:0",
            "-an", "-filter_threads", "1", "-vf",
            "fps=15,scale=w=640:h=360:force_original_aspect_ratio=decrease,pad=640:360:(ow-iw)/2:(oh-ih)/2",
            "-pix_fmt", "rgba", "-threads", "1", "-f", "rawvideo", "pipe:1",
        ])
        .env_remove("FFREPORT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Install FFmpeg on this device to view Relay video.")?;
    let mut input = decoder.stdin.take().ok_or(DECODE_ERROR)?;
    let mut output = decoder.stdout.take().ok_or(DECODE_ERROR)?;
    let feed = async move { input.write_all(&clip).await };
    let display = async {
        let mut displayed = false;
        loop {
            let mut frame = vec![0; (WIDTH * HEIGHT * 4) as usize];
            match output.read_exact(&mut frame).await {
                Ok(_) => {
                    playback.update(WIDTH, HEIGHT, frame);
                    if notice.peek().is_some() {
                        notice.set(None);
                    }
                    displayed = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof && displayed => {
                    return Ok(());
                }
                Err(_) => return Err(DECODE_ERROR),
            }
        }
    };
    let (_, displayed) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(feed, display)
    })
    .await
    .map_err(|_| DECODE_ERROR)?;
    displayed
}
