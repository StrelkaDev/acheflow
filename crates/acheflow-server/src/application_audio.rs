//! Application-scoped capture on the server Mac, using the same PCM tracks as microphones.
use crate::ingest::Input;
use acheflow_media_api::live::ApplicationAudioInventory;
use axum::{Json, http::header, response::IntoResponse};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub async fn list() -> impl IntoResponse {
    #[cfg(target_os = "macos")]
    let inventory = tokio::task::spawn_blocking(|| {
        use acheflow_camera::application_audio::{self, Error};
        let support = application_audio::support();
        ApplicationAudioInventory {
            supported: support != Err(Error::UnsupportedHost),
            applications: application_audio::applications()
                .into_iter()
                .map(|app| acheflow_media_api::live::AudioApplication {
                    bundle_id: app.bundle_id,
                    name: app.name,
                })
                .collect(),
            error: support.err().map(|error| error.message().into()),
        }
    })
    .await
    .unwrap_or_else(|_| ApplicationAudioInventory {
        supported: true,
        applications: vec![],
        error: Some("Cannot list applications on the media server".into()),
    });
    #[cfg(not(target_os = "macos"))]
    let inventory = ApplicationAudioInventory {
        supported: false,
        applications: vec![],
        error: Some(
            "Application audio capture requires macOS 14.2 or later on the media server".into(),
        ),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(inventory))
}

pub(crate) fn start(input: &Arc<Input>, shutdown: &CancellationToken) {
    #[cfg(target_os = "macos")]
    input.start_managed(shutdown, |cancel| {
        let input = input.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || run(input, cancel, runtime))
    });
    #[cfg(not(target_os = "macos"))]
    {
        let _ = shutdown;
        *input.error.lock().unwrap() = Some(
            "Application audio capture requires macOS 14.2 or later on the media server".into(),
        );
    }
}

#[cfg(target_os = "macos")]
fn run(input: Arc<Input>, cancel: CancellationToken, runtime: tokio::runtime::Handle) {
    use acheflow_camera::application_audio::Capture;
    use acheflow_media_api::visual::SourceKind;
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    let SourceKind::ApplicationAudio { bundle_id } = &input.config.kind else {
        return;
    };
    let wait = |duration| {
        runtime.block_on(async {
            tokio::select! { _ = cancel.cancelled() => {}, _ = tokio::time::sleep(duration) => {} }
        })
    };
    let mut samples = Box::new([0i16; 65536]);
    while !cancel.is_cancelled() {
        input.next_generation();
        let error = match Capture::open(bundle_id) {
            Err(error) => error.message(),
            Ok(mut capture) => {
                let track = Arc::new(crate::audio_input::AudioTrack::new(0, "PCM"));
                input.audio_tracks.lock().unwrap().insert(0, track.clone());
                let mut blocks = crate::microphone_input::macos::PcmBlocks::default();
                let started = Instant::now();
                let mut checked = started;
                *input.error.lock().unwrap() = None;
                loop {
                    if cancel.is_cancelled() {
                        break "";
                    }
                    if checked.elapsed() >= Duration::from_secs(1) {
                        if capture.changed() {
                            break "Waiting for the selected application to run and play audio";
                        }
                        checked = Instant::now();
                    }
                    match capture.read(&mut samples) {
                        Ok(Some((length, pts))) => {
                            blocks.push(&samples[..length], 2, pts, |samples, pts| {
                                track.publish(&input, pts, Arc::new(samples));
                                input.connected.store(true, Ordering::Release);
                                *input.error.lock().unwrap() = None;
                            })
                        }
                        Ok(None) => {
                            if track.latest_sample().unwrap_or(started).elapsed()
                                > Duration::from_secs(5)
                            {
                                input.connected.store(false, Ordering::Release);
                                *input.error.lock().unwrap() = Some("No application audio received. Start playback or allow system audio recording in macOS System Settings".into());
                            }
                            wait(Duration::from_millis(5));
                        }
                        Err(error) => break error.message(),
                    }
                }
            }
        };
        input.connected.store(false, Ordering::Release);
        input.has_audio.store(false, Ordering::Relaxed);
        input.audio_tracks.lock().unwrap().clear();
        if cancel.is_cancelled() {
            break;
        }
        *input.error.lock().unwrap() = Some(error.into());
        wait(Duration::from_secs(1));
    }
}
