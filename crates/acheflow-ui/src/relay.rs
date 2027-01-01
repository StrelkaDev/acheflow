pub(crate) mod monitor;

use crate::localization::{tr, tr_text, trf};
use crate::{
    live::Choice, media::VideoEncoderPicker, project::Workspace, server_access,
    server_settings::ActionButton,
};
use acheflow_media_api::{
    MediaCapabilities,
    access::Permission,
    codec_label,
    relay::{
        MAX_RELAY_OUTPUTS, MAX_RELAY_ROUTES, RelayInput, RelayOutput, RelayPhase, RelayRoute,
        RelayStatus, RelayTranscode, StartRelay, valid_rtmp_stream_key,
    },
    workspace::{BitrateMode, OutputProtocol},
};
use dioxus_native::prelude::*;
use reqwest::Method;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelayTab {
    Settings,
    Analytics,
    Preview,
    Chat,
    Interactive,
}

impl RelayTab {
    const ALL: [Self; 5] = [
        Self::Settings,
        Self::Preview,
        Self::Analytics,
        Self::Chat,
        Self::Interactive,
    ];

    pub(crate) fn visible(self) -> Self {
        if self.allowed() {
            self
        } else {
            Self::ALL
                .into_iter()
                .find(|tab| tab.allowed())
                .unwrap_or(Self::Settings)
        }
    }

    fn allowed(self) -> bool {
        match self {
            Self::Settings => server_access::section_allowed(&[Permission::RelayManage]),
            Self::Preview | Self::Analytics => {
                server_access::section_allowed(&[Permission::StudioView])
            }
            Self::Chat => crate::live::section_allowed("Chat"),
            Self::Interactive => crate::live::section_allowed("Interactive"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Analytics => "Analytics",
            Self::Preview => "Preview",
            Self::Chat => "Chat",
            Self::Interactive => "Interactive",
        }
    }
}

#[component]
pub(crate) fn Relay(
    project: Signal<Workspace>,
    visible: bool,
    mut tab: Signal<RelayTab>,
) -> Element {
    let chat_docked = use_context::<crate::live_client::LiveClient>().chat_docked();
    let sections = RelayTab::ALL
        .into_iter()
        .filter(|section| section.allowed())
        .collect::<Vec<_>>();
    let current = tab().visible();
    rsx! {
        div {class:"live-root",
            nav {class:"subnav","aria-label":tr("Relay sections"),
                for &section in &sections {
                    ActionButton {class:if current==section {"selected"}else{""},pressed:current==section,
                        aria_label:tr(section.label()),onclick:move |_|tab.set(section),{tr(section.label())}}
                }
            }
            div {class:"live-pages",
                for section in sections {
                    {
                        let selected = visible && current==section;
                        rsx! {
                            div {key:"{section.label()}",class:if selected {"tab-scroll active"}else{"tab-scroll"},
                                "aria-hidden":(!selected).to_string(),"data-relay-section":section.label(),
                                main {class:"live-content",
                                    match section {
                                        RelayTab::Settings => rsx! {RelaySettings {project,visible:selected}},
                                        RelayTab::Preview => rsx! {if selected {monitor::Monitor {project}}},
                                        RelayTab::Analytics => rsx! {if selected {RelayAnalytics {project}}},
                                        RelayTab::Chat => rsx! {crate::live::StandaloneChat {running:chat_docked}},
                                        RelayTab::Interactive => rsx! {crate::interaction::InteractivePage {key:"{project.read().id}",relay_mode:true}},
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn RelayAnalytics(project: Signal<Workspace>) -> Element {
    let endpoint = crate::media::server_url(&project.read(), "/api/relay/analytics");
    let identity = server_access::identity();
    rsx! {
        crate::interaction::Audience {}
        div {class:"page-heading",div {
            h1 {{tr("Analytics")}}
            p {{tr("Relay route statistics")}}
        }}
        match endpoint {
            Ok(endpoint) => rsx! {RouteMetrics {key:"{endpoint}:{identity:?}", endpoint}},
            Err(error) => rsx! {p {role:"alert",{tr_text(&error)}}},
        }
    }
}

#[component]
pub(crate) fn RouteMetrics(endpoint: String) -> Element {
    use acheflow_media_api::relay::RelayAnalytics;

    let mut result = use_signal(|| None);
    use_future(move || {
        let endpoint = endpoint.clone();
        async move {
            let mut failures = 0u8;
            loop {
                let response = server_access::get::<RelayAnalytics>(&endpoint).await;
                failures = if response.is_ok() {
                    0
                } else {
                    failures.saturating_add(1)
                };
                if result.peek().as_ref() != Some(&response) {
                    result.set(Some(response));
                }
                crate::scene_preview::pause(crate::live_client::polling_delay(
                    true, failures, 1500,
                ))
                .await;
            }
        }
    });
    match &*result.read() {
        Some(Ok(totals)) => rsx! {
            div {class:"stats",
                for (label, value) in [
                    ("Forwarding routes", totals.forwarding),
                    ("Waiting for source", totals.waiting),
                    ("Retrying", totals.retrying),
                    ("Configured outputs", totals.outputs),
                ] {
                    div {class:"stat",span {class:"stat-label",{tr(label)}}strong {"{value}"}}
                }
            }
        },
        Some(Err(message)) => rsx! {p {role:"alert",{tr_text(message)}}},
        None => rsx! {p {role:"status",{tr("Loading Relay analytics…")}}},
    }
}

#[component]
fn RelaySettings(project: Signal<Workspace>, visible: bool) -> Element {
    let endpoint = use_memo(move || crate::media::server_url(&project.read(), "/api/relay"));
    let identity = server_access::identity();
    let allowed = server_access::allows(Permission::RelayManage);
    let server = endpoint();
    let key = format!("{server:?}:{identity:?}:{}", project.read().project_id);
    rsx! {
        div {class:"page-heading",div {
            h1 {{tr("Relay")}}
            p {{tr("Route each incoming stream to its own destinations.")}}
        }}
        if identity.is_none() {
            p {role:"status",{tr("Connect and pair with a server to use Relay.")}}
        } else if !allowed {
            p {role:"status",{tr("Relay management permission is required.")}}
        } else { match server {
            Ok(endpoint) => rsx! {
                div {key:"{key}",
                    if visible && crate::live_client::status_visible() { crate::live::ServerLoadPanel {} }
                    RelayControls {endpoint,visible,project}
                }
            },
            Err(message) => rsx! { p {role:"alert",{tr_text(&message)}} },
        }}
    }
}

type RelayCapabilities = Resource<Option<Result<MediaCapabilities, String>>>;

#[component]
fn RelayControls(endpoint: String, visible: bool, project: Option<Signal<Workspace>>) -> Element {
    let live = try_consume_context::<crate::live_client::LiveClient>();
    let mut drafts = use_signal(|| vec![0u32]);
    let mut next_draft = use_signal(|| 1u32);
    let mut status = use_signal(|| None::<RelayStatus>);
    let mut connection = use_signal(|| None::<String>);
    let mut command_error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let poll_endpoint = endpoint.clone();
    use_resource(use_reactive((&visible,), move |(visible,)| {
        let paused = !visible || busy();
        let endpoint = poll_endpoint.clone();
        async move {
            if paused {
                return;
            }
            let mut failures = 0u8;
            loop {
                match request(Method::GET, &endpoint, None).await {
                    Ok(value) => {
                        failures = 0;
                        status.set(Some(value));
                        if connection.peek().is_some() {
                            connection.set(None);
                        }
                    }
                    Err(message) => {
                        failures = failures.saturating_add(1);
                        connection.set(Some(message));
                    }
                }
                crate::scene_preview::pause(crate::live_client::polling_delay(
                    true, failures, 1500,
                ))
                .await;
            }
        }
    }));
    let media_endpoint = format!(
        "{}/api/media/capabilities",
        endpoint.trim_end_matches("/api/relay")
    );
    let capabilities = use_resource(use_reactive((&visible,), move |(visible,)| {
        let endpoint = media_endpoint.clone();
        async move {
            if visible {
                Some(server_access::get::<MediaCapabilities>(&endpoint).await)
            } else {
                None
            }
        }
    }));
    let submit = use_callback(
        move |(method, suffix, body): (Method, String, Option<StartRelay>)| {
            if *busy.peek() || connection.peek().is_some() {
                return;
            }
            let endpoint = format!("{endpoint}{suffix}");
            busy.set(true);
            command_error.set(None);
            spawn(async move {
                match request(method, &endpoint, body).await {
                    Ok(value) => status.set(Some(value)),
                    Err(message) => command_error.set(Some(message)),
                }
                busy.set(false);
                if let Some(mut live) = live {
                    *live.status_refresh.write() += 1;
                }
            });
        },
    );
    let current = status();
    let routes = current.as_ref().map(|value| &value.routes);
    let limit = current.as_ref().and_then(|value| value.egress_limit_kbps);
    let running_rates = routes
        .into_iter()
        .flatten()
        .flat_map(|route| {
            route.outputs.iter().map(|output| {
                output
                    .transcode
                    .as_ref()
                    .map(relay_encoded_rate)
                    .or(route.input_bitrate_kbps)
            })
        })
        .collect::<Vec<_>>();
    let disabled = busy() || connection().is_some();
    let start_blocked = disabled || routes.is_none_or(|routes| routes.len() >= MAX_RELAY_ROUTES);
    let bind = current.as_ref().map(|value| value.srt_bind);
    rsx! {
        div {class:"row",
            ActionButton {id:"relay-add-source",disabled:drafts.read().len()>=MAX_RELAY_ROUTES,onclick:move |_|{
                let id=*next_draft.peek();
                next_draft.set(id+1);
                drafts.write().push(id);
            },{tr("Add source")}}
            if routes.is_some_and(|routes| routes.len()>1) {
                ActionButton {class:"stop-button",disabled,onclick:move |_|submit.call((Method::DELETE,String::new(),None)),
                    {tr("Stop all routes")}}
            }
            if current.is_none() && connection.read().is_none() { span {role:"status",class:"form-help",{tr("Checking server…")}} }
        }
        if let Some(message)=connection() { p {role:"alert",class:"field-error",{tr_text(&message)}} }
        if let Some(message)=command_error() { p {role:"alert",class:"field-error",{tr_text(&message)}} }
        if let Some(routes) = routes {
            for route in routes {
                ActiveRoute {key:"{route.input.path()}-{route.port}",route:route.clone(),bind,disabled,
                    onstop:move|(input,port):(RelayInput,u16)|submit.call((Method::DELETE,format!("/{}/{port}",input.path()),None))}
            }
        }
        for id in drafts() {
            RouteEditor {key:"{id}",project,id,capabilities,bind,running_rates:running_rates.clone(),limit,
                active_inputs:routes.into_iter().flatten().map(|route|(route.input,route.port)).collect::<Vec<_>>(),
                busy:busy(),start_blocked,removable:drafts.read().len()>1,
                onstart:move|body|submit.call((Method::POST,String::new(),Some(body))),
                onremove:move |_|drafts.write().retain(|draft|*draft!=id)}
        }
    }
}

#[component]
fn ActiveRoute(
    route: RelayRoute,
    bind: Option<std::net::IpAddr>,
    disabled: bool,
    onstop: EventHandler<(RelayInput, u16)>,
) -> Element {
    let phase = match route.phase {
        RelayPhase::WaitingForSource => "Waiting for source",
        RelayPhase::Forwarding if route.outputs.len() > 1 => "Receiving source",
        RelayPhase::Forwarding => "Forwarding",
        RelayPhase::Retrying => "Retrying",
    };
    let protocol = route.input.path().to_ascii_uppercase();
    rsx! {
        section {class:"panel relay-route",
            div {class:"panel-heading",
                h2 {{trf("{0} source · Port {1}", &[&protocol, &route.port])}}
                span {class:"badge",role:"status",{tr(phase)}}
                ActionButton {class:"stop-button",disabled,onclick:move |_|onstop.call((route.input,route.port)),{tr("Stop route")}}
            }
            div {class:"form-grid",
                div {class:"field",{publisher_details(route.input,Some(route.port),bind)}}
                div {class:"field",h3 {{tr("Outputs")}}
                    for (index,output) in route.outputs.iter().enumerate() {
                        div {class:"field",key:"{index}",
                            p {class:"readonly-field","{output.destination}"}
                            if let Some(profile)=&output.transcode {
                                p {class:"form-help",{trf("{0} · {1} × {2} · {3} FPS · {4} kbps · {5}", &[&codec_label(&profile.codec), &profile.resolution.width, &profile.resolution.height, &profile.fps, &relay_encoded_rate(profile), &profile.bitrate_mode.label()])}}
                            } else { p {class:"form-help",{tr("Stream copy")}} }
                        }
                    }
                    if route.phase==RelayPhase::Retrying {
                        p {class:"form-help",{tr("The relay will listen again. Check the publisher and destinations if it keeps retrying.")}}
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct OutputDraft {
    id: u32,
    destination: Signal<String>,
    enabled: Signal<bool>,
    transcode: Signal<RelayTranscode>,
}

impl OutputDraft {
    fn new(id: u32) -> Self {
        Self {
            id,
            destination: Signal::new(String::new()),
            enabled: Signal::new(false),
            transcode: Signal::new(RelayTranscode::default()),
        }
    }

    fn protocol(&self) -> OutputProtocol {
        if self.destination.read().trim().starts_with("srt://") {
            OutputProtocol::Srt
        } else {
            OutputProtocol::Rtmp
        }
    }

    fn valid(&self, caps: Option<&MediaCapabilities>) -> bool {
        !self.destination.read().trim().is_empty()
            && (!*self.enabled.read() || {
                let profile = self.transcode.read();
                profile.validate().is_ok()
                    && caps.is_some_and(|caps| {
                        caps.output_codecs(self.protocol()).contains(&profile.codec)
                            && caps
                                .resolve_video_encoder(&profile.codec, profile.encoder.as_deref())
                                .is_ok()
                    })
            })
    }

    fn request(&self) -> RelayOutput {
        RelayOutput {
            destination: self.destination.peek().trim().to_owned(),
            transcode: self.enabled.peek().then(|| self.transcode.peek().clone()),
        }
    }
}

#[component]
fn RouteEditor(
    project: Option<Signal<Workspace>>,
    id: u32,
    capabilities: RelayCapabilities,
    bind: Option<std::net::IpAddr>,
    active_inputs: Vec<(RelayInput, u16)>,
    running_rates: Vec<Option<u32>>,
    limit: Option<u32>,
    busy: bool,
    start_blocked: bool,
    removable: bool,
    onstart: EventHandler<StartRelay>,
    onremove: EventHandler<()>,
) -> Element {
    let preset = project.filter(|p| {
        let w = p.read();
        id == 0
            && w.project.type_id == acheflow_media_api::server::RELAY
            && w.project.data_schema_version == 1
            && w.project.settings_schema_version == 1
    });
    let mut input = use_signal(|| {
        preset
            .and_then(|p| serde_json::from_value(p.peek().project.settings["input"].clone()).ok())
            .unwrap_or(RelayInput::Rtmp)
    });
    let mut port = use_signal(|| (1936 + id % 1000).to_string());
    let mut stream_key = use_signal(crate::project::new_token);
    let mut show_url = use_signal(|| false);
    let mut passphrase = use_signal(String::new);
    let mut expected_bitrate = use_signal(String::new);
    let mut outputs = use_signal(|| {
        let saved = preset
            .and_then(|p| {
                serde_json::from_value::<Vec<RelayOutput>>(p.peek().project.data["outputs"].clone())
                    .ok()
            })
            .unwrap_or_default();
        if saved.is_empty() {
            return vec![OutputDraft::new(0)];
        }
        saved
            .into_iter()
            .enumerate()
            .map(|(i, o)| OutputDraft {
                id: i as u32,
                destination: Signal::new(o.destination),
                enabled: Signal::new(o.transcode.is_some()),
                transcode: Signal::new(o.transcode.unwrap_or_default()),
            })
            .collect()
    });
    let mut next_output = use_signal(|| outputs.peek().len() as u32);
    let available = capabilities.read();
    let caps = available
        .as_ref()
        .and_then(Option::as_ref)
        .and_then(|result| result.as_ref().ok());
    let port_number = port().parse::<u16>().ok().filter(|port| *port > 0);
    let is_srt = input() == RelayInput::Srt;
    let valid_source = port_number.is_some()
        && if is_srt {
            (10..=79).contains(&passphrase.read().len())
        } else {
            valid_rtmp_stream_key(&stream_key.read())
        };
    let full_rtmp_url = port_number
        .filter(|_| !is_srt && valid_source)
        .map(|port| format!("rtmp://127.0.0.1:{port}/live/{}", stream_key.read()));
    let valid_outputs = outputs.read().iter().all(|output| output.valid(caps));
    let input_bitrate = expected_bitrate
        .read()
        .parse::<u32>()
        .ok()
        .filter(|&value| value > 0);
    let has_copy = outputs.read().iter().any(|output| !*output.enabled.read());
    let estimate = crate::egress::Estimate::from_outputs(running_rates.into_iter().chain(
        outputs.read().iter().map(|output| {
            if *output.enabled.read() {
                Some(relay_encoded_rate(&output.transcode.read()))
            } else {
                input_bitrate
            }
        }),
    ));
    let active = port_number.is_some_and(|port| active_inputs.contains(&(input(), port)));
    let suffix = id + 1;
    rsx! {
        section {class:"panel relay-route",
            div {class:"panel-heading",h2 {{trf("Source {0}", &[&suffix])}}
                if removable && !active {ActionButton {disabled:busy,onclick:onremove,{tr("Remove source")}}}
            }
            if active {
                p {class:"padded form-help",{tr("This input is running. Stop its route to edit this setup.")}}
            } else {
                div {class:"form-grid",
                    div {class:"field",
                        Choice {label:tr("Protocol"),value:input().path(),
                            choices:vec!["RTMP · on this server".into(),"SRT · encrypted".into()],localize_options:true,
                            values:Some(vec!["rtmp".into(),"srt".into()]),disabled:busy,
                            change:move|value:String|input.set(if value=="srt" {RelayInput::Srt}else{RelayInput::Rtmp})}
                        label {class:"field",span {{tr("Listen port")}}
                            input {r#type:"text",inputmode:"numeric",maxlength:5,value:port(),disabled:busy,oninput:move|event|port.set(event.value())}
                        }
                        if is_srt {
                            label {class:"field",span {{tr("SRT passphrase")}}
                                input {r#type:"password",autocomplete:"off",maxlength:79,value:passphrase(),disabled:busy,oninput:move|event|passphrase.set(event.value())}
                            }
                            p {class:"form-help",{tr("Use 10–79 letters, digits or these symbols: - _ . ~")}}
                        } else {
                            label {class:"field",span {{tr("RTMP stream key")}}
                                input {r#type:"password",autocomplete:"off",maxlength:128,value:stream_key(),disabled:busy,
                                    oninput:move|event|stream_key.set(event.value())}
                            }
                            p {class:"form-help",{tr("Use 10–128 letters, digits or these symbols in the RTMP stream key: - _ . ~")}}
                            ActionButton {disabled:busy,onclick:move |_|{
                                stream_key.set(crate::project::new_token());
                                show_url.set(false);
                            },{tr("Generate new key")}}
                        }
                        {publisher_details(input(),port_number,bind)}
                        if let Some(url) = full_rtmp_url {
                            ActionButton {onclick:move |_| show_url.toggle(),
                                {tr(if show_url() {"Hide full RTMP URL"} else {"Show full RTMP URL"})}}
                            if show_url() {
                                label {class:"field",span {{tr("Full RTMP URL")}}
                                    input {r#type:"text",readonly:true,value:url}
                                }
                            }
                        }
                    }
                    div {class:"field",
                        if has_copy {
                            label {class:"field",span {{tr("Expected source bitrate including audio (kbps)")}}
                                input {r#type:"text",inputmode:"numeric",maxlength:10,value:expected_bitrate(),disabled:busy,
                                    oninput:move |event| expected_bitrate.set(event.value())}
                            }
                        }
                        crate::egress::Budget {estimate,limit}
                        for (index,output) in outputs().into_iter().enumerate() {
                            OutputEditor {key:"{output.id}",number:index+1,output,capabilities,busy,removable:outputs.read().len()>1,
                                onremove:move |_|outputs.write().retain(|draft|draft.id!=output.id)}
                        }
                        ActionButton {id:format!("relay-add-output-{id}"),disabled:busy||outputs.read().len()>=MAX_RELAY_OUTPUTS,onclick:move |_|{
                            let id=*next_output.peek();
                            next_output.set(id+1);
                            outputs.write().push(OutputDraft::new(id));
                        },{tr("Add output")}}
                    }
                }
                div {class:"padded row",
                    if let Some(mut target)=preset {
                        ActionButton {disabled:busy||!valid_outputs,onclick:move |_|{
                            let mut w=target.write();
                            w.project.settings=serde_json::json!({"input":input()});
                            w.project.data=serde_json::json!({"outputs":outputs.peek().iter().map(OutputDraft::request).collect::<Vec<_>>()});
                        },{tr("Save route preset in project")}}
                    }
                    ActionButton {class:"primary",disabled:start_blocked||!valid_source||!valid_outputs,onclick:move |_|{
                        if let Some(port)=port_number {
                            onstart.call(StartRelay {
                                input:*input.peek(),port,input_bitrate_kbps:input_bitrate,
                                stream_key:if is_srt {String::new()}else{stream_key.peek().clone()},
                                passphrase:if is_srt {passphrase.peek().clone()}else{String::new()},
                                outputs:outputs.peek().iter().map(OutputDraft::request).collect(),
                            });
                        }
                    },{tr("Start route")}}
                }
            }
        }
    }
}

fn relay_encoded_rate(profile: &RelayTranscode) -> u32 {
    profile
        .bitrate_kbps
        .saturating_add(profile.audio_bitrate_kbps)
}

#[component]
fn OutputEditor(
    number: usize,
    output: OutputDraft,
    capabilities: RelayCapabilities,
    busy: bool,
    removable: bool,
    onremove: EventHandler<()>,
) -> Element {
    let OutputDraft {
        mut destination,
        mut enabled,
        transcode,
        ..
    } = output;
    let available = capabilities.read();
    let available = available.as_ref().and_then(Option::as_ref);
    let caps = available.and_then(|result| result.as_ref().ok());
    let mut toggle = move || {
        let checked = *enabled.peek();
        enabled.set(!checked);
    };
    rsx! {
        div {class:"field relay-output",role:"group","aria-label":trf("Output {0}", &[&number]),
            div {class:"row",h3 {{trf("Output {0}", &[&number])}}
                if removable {ActionButton {disabled:busy,onclick:onremove,{tr("Remove output")}}}
            }
            label {class:"field",span {{tr("Destination URL")}}
                input {r#type:"password",autocomplete:"off",spellcheck:"false",maxlength:4096,placeholder:tr("Enter the destination URL"),
                    value:destination(),disabled:busy,oninput:move|event|destination.set(event.value())}
            }
            button {r#type:"button",class:"relay-transcode-toggle",role:"checkbox",
                "aria-checked":enabled().to_string(),disabled:busy,
                onclick:move |_|toggle(),
                onkeydown:move |event| {
                    if !busy && !event.is_auto_repeating() && (event.key()==Key::Named(NamedKey::Enter) || event.key()==Key::Character(" ".into())) {
                        event.prevent_default();
                        toggle();
                    }
                },
                span {class:"relay-checkbox","aria-hidden":"true",if enabled() {"✓"}}
                {tr("Transcode output")}
            }
            if enabled() {
                if let Some(caps)=caps {
                    TranscodeFields {profile:transcode,protocol:output.protocol(),capabilities:caps.clone(),disabled:busy}
                } else if let Some(Err(message))=available {
                    p {class:"field-error",role:"alert",{tr_text(message)}}
                } else {
                    p {class:"form-help",role:"status",{tr("Loading encoders…")}}
                }
            }
        }
    }
}

#[component]
fn TranscodeFields(
    mut profile: Signal<RelayTranscode>,
    protocol: OutputProtocol,
    capabilities: MediaCapabilities,
    disabled: bool,
) -> Element {
    let current = profile.read();
    rsx! {
        VideoEncoderPicker {codec:current.codec.clone(),encoder:current.encoder.clone(),protocol,
            capabilities:Some(capabilities),disabled,onchange:move|(codec,encoder)|{
                let mut profile = profile.write();
                profile.codec = codec;
                profile.encoder = encoder;
            }}
        div {class:"relay-number-row",
            TranscodeNumber {label:tr("Width"),value:current.resolution.width,disabled,onchange:move|value| profile.write().resolution.width=value}
            TranscodeNumber {label:tr("Height"),value:current.resolution.height,disabled,onchange:move|value| profile.write().resolution.height=value}
            TranscodeNumber {label:"FPS",value:current.fps,disabled,onchange:move|value| profile.write().fps=value}
        }
        Choice {label:tr("Rate control"),value:current.bitrate_mode.label(),
            choices:vec!["CBR".into(),"VBR".into()],disabled,
            change:move|value:String|profile.write().bitrate_mode=if value=="CBR" {BitrateMode::Cbr}else{BitrateMode::Vbr}}
        div {class:"relay-number-row",
            crate::live::BitrateFields {video:current.bitrate_kbps,audio:current.audio_bitrate_kbps,disabled,change:move|(video,audio)|{let mut p=profile.write();p.bitrate_kbps=video;p.audio_bitrate_kbps=audio;}}
            TranscodeNumber {label:tr("Keyframe interval (s)"),value:current.keyframe_interval_secs,disabled,onchange:move|value| profile.write().keyframe_interval_secs=value}
        }
        if let Err(message) = current.validate() {
            p {class:"field-error",role:"status",{tr_text(message)}}
        }
    }
}

#[component]
fn TranscodeNumber(
    label: &'static str,
    value: u32,
    disabled: bool,
    onchange: EventHandler<u32>,
) -> Element {
    rsx! {
        label {class:"field",span {"{label}"}
            input {r#type:"text",inputmode:"numeric",pattern:"[0-9]*",maxlength:6,
                value:if value==0 {String::new()}else{value.to_string()},disabled,
                oninput:move|event|onchange.call(event.value().parse().unwrap_or(0))}
        }
    }
}

fn publisher_details(
    input: RelayInput,
    port: Option<u16>,
    bind: Option<std::net::IpAddr>,
) -> Element {
    let Some(port) = port else {
        return VNode::empty();
    };
    match input {
        RelayInput::Rtmp => rsx! {
            p {class:"readonly-field","rtmp://127.0.0.1:{port}/live"}
            p {class:"form-help",{tr("On the server machine, configure your RTMP sender with this address and the source’s stream key.")}}
        },
        RelayInput::Srt => {
            let loopback = bind.is_some_and(|address| address.is_loopback());
            let host = bind
                .filter(|address| !address.is_unspecified())
                .map(|address| std::net::SocketAddr::new(address, port).to_string())
                .unwrap_or_else(|| format!("SERVER-HOST:{port}"));
            rsx! {
                p {class:"readonly-field","srt://{host}?mode=caller"}
                p {class:"form-help",{tr("Configure your SRT sender in caller mode with the shared passphrase and AES-128 encryption. For URL-based settings, append &pbkeylen=16&passphrase=YOUR-PASSPHRASE to the address.")}}
                if loopback {
                    p {class:"form-help",{tr("The server is listening on loopback. For a remote publisher, set the server’s RTMP bind address to a network interface.")}}
                }
            }
        }
    }
}

async fn request(
    method: Method,
    endpoint: &str,
    body: Option<StartRelay>,
) -> Result<RelayStatus, String> {
    let mut request =
        server_access::request(method, endpoint)?.timeout(std::time::Duration::from_secs(10));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "Cannot reach the relay server.")?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("This server version does not support Relay.".into());
    }
    if !status.is_success() {
        let message = response
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|value| {
                value["error"]
                    .as_str()
                    .or_else(|| value["error"]["message"].as_str())
                    .map(str::to_owned)
            });
        return Err(message.unwrap_or_else(|| trf("Relay request failed ({0}).", &[&status])));
    }
    response
        .json()
        .await
        .map_err(|_| "Invalid relay response.".into())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use blitz_dom::{Document, DocumentConfig};
    use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
    use dioxus_native::DioxusDocument;
    use std::{cell::Cell, net::Ipv4Addr, rc::Rc, time::Duration};

    struct Harness {
        endpoint: String,
        visible: Cell<Option<Signal<bool>>>,
    }

    fn app() -> Element {
        let harness = consume_context::<Rc<Harness>>();
        let visible = use_signal(|| false);
        harness.visible.set(Some(visible));
        rsx! { RelayControls { endpoint:harness.endpoint.clone(),visible:visible() }}
    }

    fn activate(doc: &mut DioxusDocument, selector: &str) {
        let target = doc
            .inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .unwrap();
        doc.inner.borrow_mut().resolve(0.);
        doc.inner.borrow_mut().set_focus_to(target);
        let mut event = BlitzKeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: Code::Enter,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        doc.handle_ui_event(UiEvent::KeyDown(event.clone()));
        event.state = KeyState::Released;
        doc.handle_ui_event(UiEvent::KeyUp(event));
        while doc.poll(None) {}
    }

    fn monitor_app() -> Element {
        let endpoint = consume_context::<String>();
        let project = use_signal(move || Workspace {
            server_url: endpoint,
            ..Default::default()
        });
        use_context_provider(|| server_access::HostedInterface(true));
        rsx! { monitor::Monitor {project} }
    }

    #[tokio::test]
    async fn monitor_switches_video_inputs_and_requests_reduced_quality() {
        use acheflow_media_api::relay::RelayPreviewSource;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (seen, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let server = axum::Router::new()
            .route("/api/relay/preview", axum::routing::get(|| async {
                axum::Json(vec![
                    RelayPreviewSource { input: RelayInput::Rtmp, port: 1936 },
                    RelayPreviewSource { input: RelayInput::Srt, port: 9000 },
                ])
            }))
            .route("/api/relay/preview/{input}/{port}", axum::routing::get(
                move |axum::extract::Path((input, port)): axum::extract::Path<(String, u16)>,
                      axum::extract::RawQuery(query): axum::extract::RawQuery| {
                    let _ = seen.send((input, port, query.unwrap_or_default()));
                    async { axum::http::StatusCode::TOO_MANY_REQUESTS }
                }
            ));
        let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let mut doc = DioxusDocument::new(
            VirtualDom::new(monitor_app).with_root_context(endpoint),
            DocumentConfig::default(),
        );
        doc.initial_build();
        for (input, port, quality) in [
            ("rtmp", 1936, false),
            ("srt", 9000, false),
            ("srt", 9000, true),
        ] {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    while doc.poll(None) {}
                    if requests.try_recv().is_ok_and(|(path, candidate, query)| {
                        path == input
                            && candidate == port
                            && query.contains(&format!("reduced={quality}"))
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            if input == "rtmp" {
                activate(&mut doc, "button[aria-label='Preview source']");
                activate(&mut doc, "button[role=option]:last-child");
            } else if !quality {
                activate(&mut doc, "button[role=checkbox]");
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn relay_loads_status_and_reveals_transcode_settings_on_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/api/relay", listener.local_addr().unwrap());
        let harness = Rc::new(Harness {
            endpoint,
            visible: Cell::new(None),
        });
        let (seen, mut polls) = tokio::sync::mpsc::unbounded_channel();
        let (send, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let server = axum::Router::new().route(
            "/api/relay",
            axum::routing::get(move || {
                let _ = seen.send(());
                async {
                    axum::Json(RelayStatus {
                        routes: Vec::new(),
                        egress_limit_kbps: Some(4_000),
                        srt_bind: Ipv4Addr::LOCALHOST.into(),
                    })
                }
            })
            .post(move |axum::Json(request): axum::Json<StartRelay>| {
                let _ = send.send(request);
                async {
                    axum::Json(RelayStatus {
                        routes: Vec::new(),
                        egress_limit_kbps: Some(4_000),
                        srt_bind: Ipv4Addr::LOCALHOST.into(),
                    })
                }
            }),
        );
        let server = server.route(
            "/api/media/capabilities",
            axum::routing::get(|| async {
                axum::Json(MediaCapabilities {
                    available: true,
                    rtmp_output: true,
                    flv_muxer: true,
                    encoders: [("libx264", false), ("h264_videotoolbox", true)]
                        .map(|(name, hardware)| acheflow_media_api::Encoder {
                            name: name.into(),
                            codec: "h264".into(),
                            description: String::new(),
                            media_type: acheflow_media_api::MediaType::Video,
                            hardware,
                            experimental: false,
                            accepts_yuv420p: Some(true),
                        })
                        .to_vec(),
                    ..Default::default()
                })
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });

        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness.clone()),
            DocumentConfig {
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../assets/DejaVuSans.woff2"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner
            .borrow_mut()
            .set_viewport(blitz_traits::shell::Viewport {
                window_size: (1200, 900),
                ..Default::default()
            });
        while doc.poll(None) {}
        assert!(polls.try_recv().is_err());
        harness.visible.get().unwrap().set(true);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                while doc.poll(None) {}
                if polls.try_recv().is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("opening Relay should start polling");
        assert!(
            doc.inner
                .borrow()
                .query_selector("input[type=password]")
                .unwrap()
                .is_some()
        );

        let codec = "[aria-label='Video codec']";
        let checkbox = "[role=checkbox][aria-checked=false]";
        assert!(doc.inner.borrow().query_selector(codec).unwrap().is_none());
        activate(&mut doc, "#relay-add-output-0");
        activate(&mut doc, "#relay-add-source");
        assert!(
            doc.inner
                .borrow()
                .query_selector("#relay-add-output-1")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            doc.inner
                .borrow()
                .root_element()
                .outer_html()
                .matches("Destination URL")
                .count(),
            3
        );
        activate(&mut doc, checkbox);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                while doc.poll(None) {}
                if doc.inner.borrow().query_selector(codec).unwrap().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("enabling transcoding should show the codec settings");
        assert!(
            doc.inner
                .borrow()
                .root_element()
                .outer_html()
                .contains("libx264")
        );

        assert!(
            doc.inner
                .borrow()
                .root_element()
                .outer_html()
                .contains("Known outputs already exceed the server limit of 4000 kbps.")
        );

        for (label, value, video) in [
            ("Stream bitrate / limit (kbps)", "12000", 11872),
            ("AAC bitrate (kbps)", "192", 11808),
            ("Stream bitrate / limit (kbps)", "250", 11808),
        ] {
            let selector = format!("input[aria-label='{label}']");
            {
                let mut inner = doc.inner.borrow_mut();
                let id = inner.query_selector(&selector).unwrap().unwrap();
                inner.resolve(0.);
                inner.set_focus_to(id);
                inner.with_text_input(id, |mut e| e.select_all());
            }
            doc.handle_ui_event(UiEvent::Paste(value.into()));
            while doc.poll(None) {}
            activate(&mut doc, &selector);
            let text = doc.inner.borrow().root_element().text_content();
            assert!(
                text.contains(&format!("Calculated video bitrate: {video} kbps")),
                "{text}"
            );
            assert!(text.contains("12000 kbps + 5%"));
        }

        let hardware = "button[aria-label='Hardware']";
        let software = "button[aria-label='Software (CPU)']";
        let selected = |doc: &DioxusDocument, selector: &str| {
            doc.inner
                .borrow()
                .query_selector(&format!("{selector}[aria-pressed=true]"))
                .unwrap()
                .is_some()
        };
        assert!(selected(&doc, software));
        activate(&mut doc, hardware);
        assert!(selected(&doc, hardware));
        assert!(selected(&doc, "button[aria-label='h264_videotoolbox']"));
        assert!(
            doc.inner
                .borrow()
                .query_selector("button[aria-label=libx264]")
                .unwrap()
                .is_none()
        );
        activate(&mut doc, software);
        assert!(selected(&doc, "button[aria-label=libx264]"));
        activate(&mut doc, hardware);

        for index in 1..=2 {
            let selector = format!("[aria-label='Output {index}'] input[type=password]");
            let id = doc
                .inner
                .borrow()
                .query_selector(&selector)
                .unwrap()
                .unwrap();
            doc.inner.borrow_mut().resolve(0.);
            doc.inner.borrow_mut().set_focus_to(id);
            doc.handle_ui_event(UiEvent::Paste(format!(
                "rtmp://receiver.example/live/destination-{index}"
            )));
            while doc.poll(None) {}
        }
        activate(&mut doc, "section.relay-route button.primary");
        let body = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                while doc.poll(None) {}
                if let Ok(request) = commands.try_recv() {
                    break request;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("starting a route should submit its encoder selections");
        assert!(valid_rtmp_stream_key(&body.stream_key));
        assert_eq!(
            body.outputs[0]
                .transcode
                .as_ref()
                .and_then(|profile| profile.encoder.as_deref()),
            Some("h264_videotoolbox")
        );
        let profile = body.outputs[0].transcode.as_ref().unwrap();
        assert_eq!(
            (profile.bitrate_kbps, profile.audio_bitrate_kbps),
            (11808, 192)
        );
        assert!(body.outputs[1].transcode.is_none());
        server.abort();
    }
}
