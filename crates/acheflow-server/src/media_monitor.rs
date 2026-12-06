use acheflow_media_api::live::{RenderLoad, SERVER_LOAD_HISTORY, ServerLoadSample};

#[path = "gpu_monitor.rs"]
mod gpu_monitor;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

const LOAD_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct ServerMonitor {
    started: OnceLock<()>,
    history: Arc<Mutex<VecDeque<ServerLoadSample>>>,
    egress: Arc<Mutex<Option<(Instant, u64)>>>,
}

impl ServerMonitor {
    pub(crate) fn start(&self) {
        self.started.get_or_init(|| {
            let history = Arc::downgrade(&self.history);
            let egress = Arc::downgrade(&self.egress);
            let gpu = gpu_monitor::start(history.clone());
            tokio::spawn(async move {
                let interval = LOAD_INTERVAL.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
                let mut ticker = tokio::time::interval(interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut system = sysinfo::System::new().ok();
                let mut primed = false;
                let mut legacy_gpu = None;
                let mut networks = sysinfo::Networks::new_with_refreshed_list().ok();
                let mut last_network_sample = Instant::now();
                while let Some(history) = history.upgrade() {
                    ticker.tick().await;
                    let Some(mut current) = system.take() else {
                        break;
                    };
                    // System calls stay off the renderer and the async workers.
                    let Ok((updated, updated_networks, sent, mut sample)) =
                        tokio::task::spawn_blocking(move || {
                            if let Some(networks) = networks.as_mut() {
                                networks.refresh(true);
                            }
                            let sent = networks.as_ref().map(|interfaces| {
                                interfaces
                                    .iter()
                                    .filter(|(name, _)| {
                                        let name = name.to_string_lossy().to_ascii_lowercase();
                                        name != "lo" && name != "lo0" && !name.contains("loopback")
                                    })
                                    .fold(0u64, |total, (_, data)| {
                                        total.saturating_add(data.transmitted())
                                    })
                            });
                            current.refresh_cpu_usage();
                            current.refresh_memory_specifics(
                                sysinfo::MemoryRefreshKind::nothing().with_ram(),
                            );
                            let sample = ServerLoadSample {
                                time_ms: crate::control::now_ms(),
                                cpu_percent: current.global_cpu_usage().clamp(0., 100.),
                                ram_used_bytes: current.used_memory(),
                                ram_total_bytes: current.total_memory(),
                                busiest_gpu_percent: None,
                                gpus: Vec::new(),
                            };
                            (current, networks, sent, sample)
                        })
                        .await
                    else {
                        break;
                    };
                    system = Some(updated);
                    networks = updated_networks;
                    let now = Instant::now();
                    let elapsed = now.duration_since(last_network_sample).as_secs_f64();
                    last_network_sample = now;
                    if primed
                        && elapsed > 0.
                        && let Some(egress) = egress.upgrade()
                    {
                        *egress.lock().unwrap() =
                            sent.map(|bytes| (now, (bytes as f64 * 8. / elapsed) as u64));
                    }
                    if primed && sample.ram_total_bytes > 0 && sample.cpu_percent.is_finite() {
                        sample.gpus = std::mem::take(&mut *gpu.lock().unwrap());
                        if !sample.gpus.is_empty() {
                            legacy_gpu = sample
                                .gpus
                                .iter()
                                .filter_map(|gpu| gpu.utilization_percent)
                                .max_by(f32::total_cmp)
                                .map(|percent| (sample.time_ms, percent));
                        }
                        sample.busiest_gpu_percent = legacy_gpu
                            .filter(|(at, _)| sample.time_ms.saturating_sub(*at) <= 2200)
                            .map(|(_, percent)| percent);
                        let mut history = history.lock().unwrap();
                        if history
                            .back()
                            .is_some_and(|last| last.time_ms >= sample.time_ms)
                        {
                            history.clear();
                        }
                        history.push_back(sample);
                        if history.len() > SERVER_LOAD_HISTORY {
                            history.pop_front();
                        }
                    }
                    primed = true;
                    drop(history);
                }
            });
        });
    }

    pub(crate) fn latest(&self) -> Option<ServerLoadSample> {
        self.history.lock().unwrap().back().cloned()
    }

    pub(crate) fn egress_bps(&self) -> Option<u64> {
        self.egress
            .lock()
            .unwrap()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(2))
            .map(|(_, bps)| bps)
    }

    pub fn samples_since(&self, after: Option<u64>) -> Vec<ServerLoadSample> {
        self.start();
        let history = self.history.lock().unwrap();
        let after = after.filter(|&cursor| {
            history
                .back()
                .is_some_and(|sample| sample.time_ms >= cursor)
        });
        history
            .iter()
            .filter(|sample| after.is_none_or(|cursor| sample.time_ms > cursor))
            .cloned()
            .collect()
    }
}

#[derive(Default)]
pub struct RenderMonitor {
    frames: VecDeque<(Instant, Duration, bool)>,
    cached: Option<(Instant, RenderLoad)>,
    gpu_profile: Option<acheflow_media_api::live::GpuFrameProfile>,
}

impl RenderMonitor {
    pub fn record_gpu_profile(
        &mut self,
        profile: Option<acheflow_media_api::live::GpuFrameProfile>,
    ) {
        self.gpu_profile = profile;
        self.cached = None;
    }

    pub fn record(&mut self, now: Instant, elapsed: Duration, presented: bool) {
        self.frames.push_back((now, elapsed, presented));
        self.frames
            .retain(|(at, _, _)| now.duration_since(*at) <= Duration::from_secs(2));
    }

    pub fn snapshot(&mut self, now: Instant, fps: u32) -> (Instant, RenderLoad) {
        if let Some((at, load)) = self.cached.as_ref()
            && now.duration_since(*at) < LOAD_INTERVAL
        {
            return (*at, load.clone());
        }
        let load = self.status(now, fps);
        self.cached = Some((now, load.clone()));
        (now, load)
    }

    pub fn status(&self, now: Instant, fps: u32) -> RenderLoad {
        let period = Duration::from_secs_f64(1. / f64::from(fps));
        let mut durations = Vec::new();
        let mut completed = 0;
        let mut missed = 0;
        let mut oldest = now;
        for (at, elapsed, presented) in &self.frames {
            if now.duration_since(*at) > Duration::from_secs(2) {
                continue;
            }
            oldest = oldest.min(at.checked_sub(*elapsed).unwrap_or(*at));
            durations.push(*elapsed);
            completed += usize::from(*presented);
            missed += usize::from(!presented || *elapsed > period);
        }
        if durations.is_empty() {
            return RenderLoad {
                target_fps: fps,
                ..Default::default()
            };
        }
        durations.sort_unstable();
        let p95 = durations[(durations.len() * 95).div_ceil(100) - 1];
        RenderLoad {
            target_fps: fps,
            observed_fps: completed as f64 / now.duration_since(oldest).max(period).as_secs_f64(),
            p95_ms: p95.as_secs_f64() * 1000.,
            deadline_miss_percent: 100. * missed as f64 / durations.len() as f64,
            gpu_profile: self.gpu_profile.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_deadline_misses_separately_from_render_p95() {
        let start = Instant::now();
        let mut monitor = RenderMonitor::default();
        monitor.record(
            start + Duration::from_millis(20),
            Duration::from_millis(20),
            true,
        );
        monitor.record(
            start + Duration::from_millis(90),
            Duration::from_millis(50),
            true,
        );
        let status = monitor.status(start + Duration::from_millis(100), 30);
        assert_eq!(status.target_fps, 30);
        assert_eq!(status.p95_ms, 50.);
        assert_eq!(status.deadline_miss_percent, 50.);
        assert_eq!(status.observed_fps, 20.);
    }
}
