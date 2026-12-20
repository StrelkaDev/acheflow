use super::*;

pub(super) async fn write_video(
    mut stdin: tokio::process::ChildStdin,
    video: watch::Receiver<RenderedVideo>,
    fps: u32,
    epoch: oneshot::Receiver<tokio::time::Instant>,
    status: &Mutex<OutputStatus>,
    #[cfg(test)] orientation: acheflow_media_api::workspace::Orientation,
) -> String {
    let Ok(started) = epoch.await else {
        return "Encoder audio clock did not start".into();
    };
    let period = Duration::from_secs_f64(1. / fps as f64);
    let mut ticker = tokio::time::interval_at(started, period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next = 0;
    let mut previous = video.borrow().clone();
    #[cfg(test)]
    crate::av_timing_tests::trace_epoch(orientation, started.into_std());
    loop {
        ticker.tick().await;
        let elapsed = started.elapsed();
        let skipped =
            skipped_video_frames(next, elapsed, period, VIDEO_CATCH_UP).or_else(|error| {
                // FFmpeg probes the raw inputs before it reports progress. Allow
                // a bounded initial burst without raising the on-air budget.
                if status.lock().unwrap().frames == 0 {
                    skipped_video_frames(next, elapsed, period, VIDEO_STARTUP_CATCH_UP)
                } else {
                    Err(error)
                }
            });
        let skipped = match skipped {
            Ok(Some(skipped)) => skipped,
            Ok(None) => continue,
            Err(error) => return error,
        };
        let image = video.borrow().clone();
        let old_slots = skipped_before_render(
            next,
            skipped,
            period,
            image
                .rendered_at
                .saturating_duration_since(started.into_std()),
        );
        let write = async {
            for i in 0..=skipped {
                let frame = if i < old_slots { &previous } else { &image };
                stdin.write_all(frame.image.as_raw()).await?;
                #[cfg(test)]
                crate::av_timing_tests::trace_image(
                    "encoder",
                    orientation,
                    frame.rendered_at,
                    Some(((next + i) * period.as_nanos() * 48_000 / 1_000_000_000) as i64),
                    &frame.image,
                );
            }
            Ok::<(), std::io::Error>(())
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(3), write).await,
            Ok(Ok(()))
        ) {
            return "Video output stopped or stalled".into();
        }
        if skipped > 0 {
            let mut status = status.lock().unwrap();
            status.repeated_video_frames =
                status.repeated_video_frames.saturating_add(skipped as u64);
        }
        previous = image;
        next += skipped + 1;
    }
}

fn skipped_before_render(next: u128, skipped: u128, period: Duration, completed: Duration) -> u128 {
    completed
        .as_nanos()
        .div_ceil(period.as_nanos())
        .saturating_sub(next)
        .min(skipped)
}

#[test]
fn catch_up_uses_a_new_frame_only_after_its_render_deadline() {
    let period = Duration::from_millis(40);
    assert_eq!(
        skipped_before_render(2, 3, period, Duration::from_millis(109)),
        1
    );
    assert_eq!(
        skipped_before_render(2, 3, period, Duration::from_millis(80)),
        0
    );
    assert_eq!(
        skipped_before_render(2, 3, period, Duration::from_millis(205)),
        3
    );
}

fn skipped_video_frames(
    next: u128,
    elapsed: Duration,
    period: Duration,
    budget: Duration,
) -> Result<Option<u128>, String> {
    let slot = elapsed.as_nanos() / period.as_nanos();
    let Some(skipped) = slot.checked_sub(next) else {
        return Ok(None);
    };
    if skipped > budget.as_nanos().div_ceil(period.as_nanos()) {
        return Err(format!(
            "Video output fell behind: {skipped} frame slots missed"
        ));
    }
    Ok(Some(skipped))
}

#[cfg(test)]
#[test]
fn video_clock_preserves_missed_slots_within_its_catch_up_budget() {
    let frame = Duration::from_millis(40);
    assert_eq!(
        skipped_video_frames(1, frame, frame, VIDEO_CATCH_UP).unwrap(),
        Some(0)
    );
    assert_eq!(
        skipped_video_frames(1, Duration::from_millis(125), frame, VIDEO_CATCH_UP).unwrap(),
        Some(2)
    );
    assert_eq!(
        skipped_video_frames(4, Duration::from_millis(125), frame, VIDEO_CATCH_UP).unwrap(),
        None
    );
    assert!(skipped_video_frames(1, Duration::from_millis(260), frame, VIDEO_CATCH_UP).is_err());
    assert_eq!(
        skipped_video_frames(1, Duration::from_millis(260), frame, VIDEO_STARTUP_CATCH_UP).unwrap(),
        Some(5)
    );
}

pub(super) async fn feed_audio(
    listener: TcpListener,
    mut audio: broadcast::Receiver<Arc<PcmBlock>>,
    cancel: &CancellationToken,
    epoch: oneshot::Sender<tokio::time::Instant>,
    status: &Mutex<OutputStatus>,
) -> Option<String> {
    // Wait for a mixer slot before feeding either encoder pipe. FFmpeg needs
    // video before it opens the PCM socket, so retain this first block here.
    let first = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match audio.recv().await {
                Ok(block) => return Some(block),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .await;
    let first = match first {
        Ok(Some(block)) => block,
        Ok(None) => return Some("Audio mixer channel closed".into()),
        Err(_) => return Some("Audio mixer clock did not start".into()),
    };
    if epoch.send(first.scheduled).is_err() {
        return None;
    }
    let Ok(Ok((socket, _))) =
        tokio::time::timeout(Duration::from_secs(10), listener.accept()).await
    else {
        return Some("Encoder audio connection failed".into());
    };
    write_audio(socket, audio, cancel, Some(first), Some(status))
        .await
        .err()
}

pub(super) async fn write_audio(
    mut socket: impl AsyncWrite + Unpin,
    mut audio: broadcast::Receiver<Arc<PcmBlock>>,
    cancel: &CancellationToken,
    mut first: Option<Arc<PcmBlock>>,
    status: Option<&Mutex<OutputStatus>>,
) -> Result<(), String> {
    let mut lost_blocks = 0u64;
    let mut next_sequence = None;
    let mut initial_lag = 0u64;
    loop {
        let packet = if let Some(first) = first.take() {
            Ok(first)
        } else {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(()),
                packet = audio.recv() => packet,
            }
        };
        let packet = match packet {
            Ok(packet) => packet,
            Err(broadcast::error::RecvError::Closed) => {
                return Err("Audio mixer channel closed".into());
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                if next_sequence.is_none() {
                    initial_lag = initial_lag.saturating_add(skipped);
                }
                continue;
            }
        };
        let skipped = match next_sequence {
            Some(next) => packet
                .sequence
                .checked_sub(next)
                .ok_or("Audio mixer clock moved backwards")?,
            None => initial_lag,
        };
        next_sequence = Some(packet.sequence + 1);
        lost_blocks = lost_blocks.saturating_add(skipped);
        if lost_blocks > MAX_AUDIO_GAP_BLOCKS {
            return Err(format!(
                "Audio output fell behind: {lost_blocks} audio blocks lost before catching up"
            ));
        }
        // Raw PCM carries only sample count. Cover both mixer scheduling gaps
        // and dropped receiver packets exactly once.
        let write = async {
            if skipped > 0 {
                socket
                    .write_all(&AUDIO_GAP_SILENCE[..skipped as usize * PCM_BLOCK_BYTES])
                    .await?;
            }
            socket.write_all(&packet.bytes).await
        };
        let written = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            written = tokio::time::timeout(Duration::from_secs(3), write) => written,
        };
        match written {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(format!("Encoder audio socket write failed: {error}")),
            Err(_) => return Err("Encoder audio socket write timed out".into()),
        }
        if skipped > 0
            && let Some(status) = status
        {
            let mut status = status.lock().unwrap();
            status.inserted_audio_blocks = status.inserted_audio_blocks.saturating_add(skipped);
        }
        if lost_blocks != 0 && audio.is_empty() {
            crate::diagnostics::record(
                "warn",
                "output",
                &format!("Audio output recovered after replacing {lost_blocks} lost PCM blocks"),
            );
            lost_blocks = 0;
        }
    }
}
