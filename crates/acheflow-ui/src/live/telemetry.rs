use super::*;

#[derive(Clone, Copy)]
struct RenderSample {
    time_ms: u64,
    target_fps: u32,
    p95_ms: f64,
}

#[component]
pub(super) fn StudioRenderTelemetry(
    orientation: Orientation,
    time_seconds: f64,
    load: acheflow_media_api::live::RenderLoad,
) -> Element {
    let client = use_context::<LiveClient>();
    let snapshot = client.telemetry.read();
    let (time_seconds, load) = snapshot
        .as_ref()
        .filter(|snapshot| {
            snapshot.workspace_id.as_deref() == Some(client.project.read().id.as_str())
                && snapshot.project_id.as_ref() == Some(&client.project.read().project_id)
        })
        .and_then(|snapshot| {
            snapshot
                .render
                .iter()
                .find(|format| format.orientation == orientation)
        })
        .map_or((time_seconds, load), |sample| {
            (sample.time_seconds, sample.load.clone())
        });
    rsx! {StudioRenderProfile {time_seconds,load,project:client.project}}
}

#[component]
fn StudioRenderProfile(
    time_seconds: f64,
    load: acheflow_media_api::live::RenderLoad,
    project: Signal<Workspace>,
) -> Element {
    let mut open = use_signal(|| false);
    let mut history = use_signal(std::collections::VecDeque::<RenderSample>::new);
    use_effect(use_reactive(
        (&time_seconds, &load.target_fps, &load.p95_ms),
        move |(time_seconds, target_fps, p95_ms)| {
            let sample = RenderSample {
                time_ms: (time_seconds * 1000.) as u64,
                target_fps,
                p95_ms,
            };
            if history.peek().back().is_some_and(|last| {
                last.time_ms > sample.time_ms || last.target_fps != sample.target_fps
            }) {
                history.write().clear();
            }
            if history
                .peek()
                .back()
                .is_some_and(|last| sample.time_ms - last.time_ms < 250)
            {
                return;
            }
            let mut history = history.write();
            history.retain(|point| sample.time_ms - point.time_ms <= 60_000);
            history.push_back(sample);
        },
    ));
    let budget = 1000. / f64::from(load.target_fps.max(1));
    rsx! {
        div {class:"studio-format-load",
            span {"{load.observed_fps:.1} / {load.target_fps} FPS"}
            span {{trf("Render p95 {0} ms / {1} ms budget", &[&format_args!("{:.1}", load.p95_ms), &format_args!("{:.1}", budget)])}}
            span {{trf("{0}% over frame budget", &[&format_args!("{:.1}", load.deadline_miss_percent)])}}
            ActionButton {expanded:Some(open()),onclick:move |_|open.set(!open()),
                if open() {{tr("Hide render graph")}} else {{tr("Render graph")}}
            }
        }
        if open() {
            {
                let history = history.read();
                let ceiling = history.iter().map(|point| point.p95_ms).fold(budget * 1.25, f64::max);
                let path = history.back().map(|last| plot_path(
                    history.iter().map(|point| (point.time_ms, Some(100. * point.p95_ms / ceiling))),
                    last.time_ms,
                )).unwrap_or_default();
                rsx! {div {class:"studio-render-graph",
                    span {class:"form-help",{tr("Render p95 · last 60 seconds · dashed line is the frame budget")}}
                    LoadPlot {path,stroke:"#ffab70",label:tr("Frame render time over the last 60 seconds"),threshold:Some(100. * budget / ceiling)}
                    if let Some(profile) = load.gpu_profile.clone() {
                        GpuRenderPasses {project,profile}
                    } else {
                        p {class:"form-help",{tr("GPU pass timing requires a timestamp-capable adapter and a rendered sample.")}}
                    }
                }}
            }
        }
    }
}

#[component]
fn GpuRenderPasses(
    project: Signal<Workspace>,
    profile: acheflow_media_api::live::GpuFrameProfile,
) -> Element {
    let workspace = project.read();
    let scene = workspace
        .scenes
        .iter()
        .find(|scene| scene.id == profile.scene_id);
    let mut layers = std::collections::BTreeMap::new();
    let mut combined = Vec::new();
    for pass in &profile.passes {
        if let Some(layer_id) = pass.layer_id {
            layers
                .entry((pass.viewport_id, layer_id, pass.source_id))
                .or_insert_with(Vec::new)
                .push(pass);
        } else {
            combined.push(pass);
        }
    }
    let duration = |passes: &[&acheflow_media_api::live::GpuPassTiming]| {
        passes.iter().map(|pass| pass.elapsed_ms).sum::<f64>()
    };
    let mut layers = layers.into_iter().collect::<Vec<_>>();
    layers.sort_by(|(_, a), (_, b)| duration(b).total_cmp(&duration(a)));
    let viewport_name = |id: u64| {
        scene
            .and_then(|scene| scene.spatial.as_ref())
            .and_then(|spatial| spatial.objects.iter().find(|object| object.id == id))
            .map(|object| object.name.clone())
            .unwrap_or_else(|| trf("Viewport {0}", &[&id]))
    };
    rsx! {
        div {class:"studio-gpu-profile",
            h3 {{tr("GPU render passes")}}
            p {class:"form-help",{tr("Latest sampled frame. Layer totals include crop and effects executed on this frame. Composition is batched per viewport.")}}
            if profile.truncated {p {class:"form-help",{tr("This frame exceeded the 128-pass sampling limit.")}}}
            for ((viewport, layer, source), passes) in layers {
                {
                    let name = workspace.sources.iter().find(|item| Some(item.id)==source)
                        .map(|item| item.name.as_str()).unwrap_or("Source");
                    let total = duration(&passes);
                    rsx! {
                        div {key:"{viewport:?}-{layer}",class:"studio-gpu-layer",
                            strong {{trf("{0} · layer {1}", &[&name, &layer])}}
                            if let Some(id)=viewport {span {class:"form-help","{viewport_name(id)}"}}
                            span {{trf("{0} ms", &[&format_args!("{:.3}", total)])}}
                            div {class:"studio-gpu-pass-list",
                                for (index,pass) in passes.iter().enumerate() {
                                    span {key:"{index}",{trf("{0} · {1} ms", &[&pass.stage, &format_args!("{:.3}", pass.elapsed_ms)])}}
                                }
                            }
                        }
                    }
                }
            }
            for pass in combined {
                div {class:"studio-gpu-layer",
                    strong {"{pass.stage}"}
                    if let Some(id)=pass.viewport_id {span {class:"form-help","{viewport_name(id)}"}}
                    span {{trf("{0} ms", &[&format_args!("{:.3}", pass.elapsed_ms)])}}
                }
            }
        }
    }
}

#[component]
pub(crate) fn ServerLoadPanel() -> Element {
    let client = use_context::<LiveClient>();
    let Some(access) = try_consume_context::<crate::server_access::AccessState>() else {
        return rsx! {};
    };
    let session = access.session.read();
    let Some(session) = session.as_ref() else {
        return rsx! {};
    };
    let host = &session.server_id;
    if !crate::server_access::allows(acheflow_media_api::access::Permission::MediaManage)
        || client
            .telemetry
            .read()
            .as_ref()
            .and_then(|t| t.load_host.as_ref())
            != Some(host)
    {
        return rsx! {};
    }
    let samples = (client.server_load)();
    rsx! {if !samples.is_empty() {ServerLoad {samples, host:host.clone()}}}
}

#[component]
pub(crate) fn ServerLoad(
    host: String,
    samples: Vec<acheflow_media_api::live::ServerLoadSample>,
) -> Element {
    let Some(latest) = samples.last() else {
        return rsx! {};
    };
    let ram_gib = latest.ram_used_bytes as f64 / (1u64 << 30) as f64;
    let total_gib = latest.ram_total_bytes as f64 / (1u64 << 30) as f64;
    let cpu_path = load_path(&samples, |sample| Some(f64::from(sample.cpu_percent)));
    let ram_path = load_path(&samples, |sample| {
        (sample.ram_total_bytes > 0)
            .then(|| 100. * sample.ram_used_bytes as f64 / sample.ram_total_bytes as f64)
    });
    let current_gpu = samples
        .iter()
        .rev()
        .take_while(|sample| latest.time_ms.saturating_sub(sample.time_ms) <= 2200)
        .find(|sample| !sample.gpus.is_empty());
    rsx! {
        section {class:"panel studio-server-load",
            div {class:"panel-heading",h2 {{tr("Server load")}" · {host}"}span {class:"form-help",{tr("Last 60 seconds")}}}
            div {class:"studio-load-history",
                div {
                    span {"CPU {latest.cpu_percent:.0}%"}
                    LoadPlot {path:cpu_path,stroke:"#ffab70",label:tr("Server CPU usage over the last 60 seconds")}
                }
                div {
                    span {{trf("RAM {0} / {1} GiB", &[&format_args!("{:.1}", ram_gib), &format_args!("{:.1}", total_gib)])}}
                    LoadPlot {path:ram_path,stroke:"#78c9b1",label:tr("Server memory usage over the last 60 seconds")}
                }
                if let Some(sample)=current_gpu {
                        for gpu in &sample.gpus {
                            div {key:"{gpu.id}",class:"studio-gpu-load",
                                strong {"{gpu.name}"}
                                if let Some(utilization)=gpu.utilization_percent {
                                    span {{trf("Activity {0}%", &[&format_args!("{:.0}", utilization)])}}
                                    LoadPlot {path:gpu_load_path(&samples,&gpu.id,|gpu|gpu.utilization_percent.map(f64::from)),stroke:"#aab7ff",label:tr("GPU utilization over the last 60 seconds")}
                                }
                                if let Some(used)=gpu.memory_used_bytes {
                                    {
                                        let used = used as f64 / (1u64<<30) as f64;
                                        rsx!{
                                            if gpu.unified_memory {
                                                span {{trf("GPU shared RAM {0} GiB", &[&format_args!("{:.1}", used)])}}
                                            } else if let Some(total)=gpu.memory_total_bytes {
                                                {let total = total as f64 / (1u64<<30) as f64;rsx!{span {{trf("VRAM {0} / {1} GiB", &[&format_args!("{:.1}", used), &format_args!("{:.1}", total)])}}}}
                                                LoadPlot {path:gpu_load_path(&samples,&gpu.id,|gpu|Some(100. * gpu.memory_used_bytes? as f64 / gpu.memory_total_bytes?.max(1) as f64)),stroke:"#78c9b1",label:tr("Video memory usage over the last 60 seconds")}
                                            } else {
                                                span {{trf("VRAM {0} GiB", &[&format_args!("{:.1}", used)])}}
                                            }
                                        }
                                    }
                                }
                                if let Some(encoder)=gpu.encoder_percent {
                                    span {{trf("Video encoder {0}%", &[&format_args!("{:.0}", encoder)])}}
                                    LoadPlot {path:gpu_load_path(&samples,&gpu.id,|gpu|gpu.encoder_percent.map(f64::from)),stroke:"#aab7ff",label:tr("Video encoder utilization over the last 60 seconds")}
                                }
                                if let Some(decoder)=gpu.decoder_percent {
                                    span {{trf("Video decoder {0}%", &[&format_args!("{:.0}", decoder)])}}
                                    LoadPlot {path:gpu_load_path(&samples,&gpu.id,|gpu|gpu.decoder_percent.map(f64::from)),stroke:"#aab7ff",label:tr("Video decoder utilization over the last 60 seconds")}
                                }
                            }
                        }
                } else if let Some(gpu)=latest.busiest_gpu_percent {
                    div {
                        span {{trf("Busiest GPU {0}%", &[&format_args!("{:.0}", gpu)])}}
                        LoadPlot {path:load_path(&samples,|sample|sample.busiest_gpu_percent.map(f64::from)),stroke:"#aab7ff",label:tr("Highest reported GPU usage over the last 60 seconds")}
                    }
                }
            }
        }
    }
}

#[component]
fn LoadPlot(
    path: String,
    stroke: &'static str,
    label: &'static str,
    #[props(default)] threshold: Option<f64>,
) -> Element {
    rsx! {
        svg {class:"studio-load-plot",xmlns:"http://www.w3.org/2000/svg",view_box:"-1 -1 242 62",preserve_aspect_ratio:"none",role:"img","aria-label":label,
            // Blitz serializes the SVG subtree for painting. Keep strokes in the SVG.
            for y in [0, 30, 60] {line {x1:"0",x2:"240",y1:y.to_string(),y2:y.to_string(),stroke:"#303b4e",stroke_width:"0.6"}}
            if let Some(threshold)=threshold {
                {let y=(60. * (1. - threshold / 100.)).to_string();rsx!{
                    line {x1:"0",x2:"240",y1:y.clone(),y2:y,stroke:"#b4bec9",stroke_dasharray:"4 3","aria-hidden":"true"}
                }}
            }
            path {d:path,fill:"none",stroke,stroke_width:"1.5",vector_effect:"non-scaling-stroke"}
        }
    }
}

fn gpu_load_path(
    samples: &[acheflow_media_api::live::ServerLoadSample],
    id: &str,
    value: impl Fn(&acheflow_media_api::live::GpuLoadSample) -> Option<f64>,
) -> String {
    let Some(last) = samples.last() else {
        return String::new();
    };
    plot_path(
        samples
            .iter()
            .filter(|sample| !sample.gpus.is_empty())
            .map(|sample| {
                (
                    sample.time_ms,
                    sample.gpus.iter().find(|gpu| gpu.id == id).and_then(&value),
                )
            }),
        last.time_ms,
    )
}

fn load_path(
    samples: &[acheflow_media_api::live::ServerLoadSample],
    value: impl Fn(&acheflow_media_api::live::ServerLoadSample) -> Option<f64>,
) -> String {
    let Some(last) = samples.last() else {
        return String::new();
    };
    plot_path(
        samples.iter().map(|sample| (sample.time_ms, value(sample))),
        last.time_ms,
    )
}

fn plot_path(samples: impl IntoIterator<Item = (u64, Option<f64>)>, last_ms: u64) -> String {
    use std::fmt::Write;

    let mut path = String::new();
    let mut previous = None;
    for (time_ms, value) in samples {
        let age = last_ms.saturating_sub(time_ms);
        if age > 60_000 {
            continue;
        }
        if let Some(percent) = value.filter(|percent| percent.is_finite()) {
            let command = if previous.is_some_and(|time| time_ms.saturating_sub(time) <= 1500) {
                'L'
            } else {
                'M'
            };
            let x = 240. * (1. - age as f64 / 60_000.);
            let y = 60. * (1. - percent.clamp(0., 100.) / 100.);
            let _ = write!(path, "{command}{x:.2},{y:.2} ");
            previous = Some(time_ms);
        } else {
            previous = None;
        }
    }
    path
}

#[cfg(test)]
mod load_history_tests {
    use super::*;
    use acheflow_media_api::live::ServerLoadSample;

    #[test]
    fn blitz_paints_the_grid_and_metric_line() {
        use blitz_dom::DocumentConfig;
        use dioxus_native::DioxusDocument;

        fn chart() -> Element {
            rsx! {LoadPlot {path:"M0,40 L240,0",stroke:"#ffab70",label:"CPU usage"}}
        }
        let mut doc = DioxusDocument::new(VirtualDom::new(chart), DocumentConfig::default());
        doc.initial_build();
        let mut dom = doc.inner.borrow_mut();
        dom.resolve(0.);
        let id = dom.query_selector(".studio-load-plot").unwrap().unwrap();
        let tree = dom
            .get_node(id)
            .unwrap()
            .element_data()
            .unwrap()
            .svg_data()
            .unwrap();
        let bounds = tree.root().abs_stroke_bounding_box();
        assert!(
            bounds.top() < 1. && bounds.bottom() > 61.,
            "grid strokes at both ends of the chart"
        );
        assert!(
            bounds.left() < 1.,
            "the diagonal history stroke extends past the horizontal grid"
        );
    }

    #[test]
    fn gpu_history_keeps_sparse_samples_separate_per_device() {
        let device = |id: &str, utilization_percent| acheflow_media_api::live::GpuLoadSample {
            id: id.into(),
            utilization_percent: Some(utilization_percent),
            ..Default::default()
        };
        let sample = |time_ms, gpus| ServerLoadSample {
            time_ms,
            cpu_percent: 0.,
            ram_used_bytes: 1,
            ram_total_bytes: 2,
            busiest_gpu_percent: None,
            gpus,
        };
        let samples = [
            sample(1000, vec![device("first", 20.), device("second", 90.)]),
            sample(1250, vec![]),
            sample(2000, vec![device("first", 40.), device("second", 80.)]),
            sample(2250, vec![]),
        ];
        assert_eq!(
            gpu_load_path(&samples, "first", |gpu| gpu
                .utilization_percent
                .map(f64::from)),
            "M235.00,48.00 L239.00,36.00 "
        );
    }

    #[test]
    fn load_path_uses_elapsed_time_and_breaks_on_missing_measurements() {
        let sample = |time_ms, busiest_gpu_percent| ServerLoadSample {
            time_ms,
            cpu_percent: 0.,
            ram_used_bytes: 1,
            ram_total_bytes: 2,
            busiest_gpu_percent,
            gpus: vec![],
        };
        let samples = [
            sample(0, Some(100.)),
            sample(63_000, Some(50.)),
            sample(63_500, Some(75.)),
            sample(64_000, None),
            sample(65_000, Some(100.)),
        ];
        assert_eq!(
            load_path(&samples, |sample| sample.busiest_gpu_percent.map(f64::from)),
            "M232.00,30.00 L234.00,15.00 M240.00,0.00 "
        );
    }
}
