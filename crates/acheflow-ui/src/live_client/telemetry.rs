use super::{LiveClient, LiveTelemetryInterval, polling_delay, request_media_at, status_visible};
use acheflow_media_api::live::{MediaTelemetry, SERVER_LOAD_HISTORY, ServerLoadSample};
use dioxus_native::prelude::*;

pub(super) fn poll(
    client: LiveClient,
    identity: Memo<(
        String,
        String,
        acheflow_media_api::server_workspace::ProjectId,
        Option<String>,
    )>,
    telemetry: Option<LiveTelemetryInterval>,
) {
    use_resource(move || {
        let mut client = client;
        let owner = identity();
        let foreground = telemetry.and_then(|interval| (interval.0)());
        let endpoint = crate::media::server_url(&client.project.peek(), "/api/live/telemetry");
        let visible = status_visible();
        async move {
            if !visible {
                return;
            }
            let (Some(interval), Ok(endpoint)) = (foreground, endpoint) else {
                return;
            };
            let mut failures = 0u8;
            let mut after = None;
            loop {
                let started = web_time::Instant::now();
                let url = after.map_or_else(
                    || endpoint.clone(),
                    |cursor| format!("{endpoint}?after={cursor}"),
                );
                let result =
                    request_media_at::<MediaTelemetry>(reqwest::Method::GET, &url, None).await;
                if owner != identity() {
                    return;
                }
                match result {
                    Ok(mut snapshot) => {
                        failures = 0;
                        if snapshot.load_host.is_none() {
                            after = None;
                            snapshot.server_load.clear();
                            if !client.server_load.peek().is_empty() {
                                client.server_load.set(Vec::new());
                            }
                        } else if !snapshot.server_load.is_empty() {
                            let samples = std::mem::take(&mut snapshot.server_load);
                            let mut history = client.server_load.write();
                            merge_load_history(&mut history, samples, after);
                            after = history.last().map(|sample| sample.time_ms);
                        } else if after.is_none() && !client.server_load.peek().is_empty() {
                            client.server_load.set(Vec::new());
                        }
                        if client.telemetry.peek().as_ref() != Some(&snapshot) {
                            client.telemetry.set(Some(snapshot));
                        }
                    }
                    Err(_) => {
                        failures = failures.saturating_add(1);
                        after = None;
                        if client.telemetry.peek().is_some() {
                            client.telemetry.set(None);
                        }
                        if !client.server_load.peek().is_empty() {
                            client.server_load.set(Vec::new());
                        }
                    }
                }
                let delay = polling_delay(true, failures, interval);
                let elapsed = started.elapsed().as_millis().min(u128::from(delay)) as u32;
                crate::scene_preview::pause(delay - elapsed).await;
            }
        }
    });
}

fn merge_load_history(
    history: &mut Vec<ServerLoadSample>,
    samples: Vec<ServerLoadSample>,
    after: Option<u64>,
) {
    if after.is_none()
        || samples
            .last()
            .zip(after)
            .is_some_and(|(sample, cursor)| sample.time_ms < cursor)
    {
        history.clear();
    }
    for sample in samples {
        if history
            .last()
            .is_none_or(|last| last.time_ms < sample.time_ms)
        {
            history.push(sample);
        }
    }
    history.drain(..history.len().saturating_sub(SERVER_LOAD_HISTORY));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_history_deduplicates_and_recovers_after_clock_reset() {
        let sample = |time_ms| ServerLoadSample {
            time_ms,
            cpu_percent: 0.,
            ram_used_bytes: 0,
            ram_total_bytes: 1,
            busiest_gpu_percent: None,
            gpus: Vec::new(),
        };
        let mut history = vec![sample(100), sample(200)];
        merge_load_history(&mut history, vec![sample(200), sample(300)], Some(200));
        assert_eq!(history, vec![sample(100), sample(200), sample(300)]);
        merge_load_history(&mut history, vec![sample(50)], Some(300));
        assert_eq!(history, vec![sample(50)]);
        merge_load_history(&mut history, vec![sample(50), sample(100)], None);
        assert_eq!(history, vec![sample(50), sample(100)]);
    }
}
