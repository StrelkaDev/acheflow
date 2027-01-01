use crate::fps::FrameRateInput;
use crate::layer_editor::LayerEditor;
use crate::live_client::{Action, LiveClient, LiveNotice};
use crate::localization::{tr, tr_text, trf};
use crate::media::{EncoderPicker, use_capabilities};
use crate::project::{Orientation, Output, OutputProtocol, Resolution, Workspace};
use crate::scene_canvas::Canvas;
use crate::server_settings::ActionButton;
use crate::video_preview::VideoPreview;
use acheflow_media_api::access::Permission as P;
use acheflow_media_api::live::{
    FormatSettingsEdit, LiveStatus, MeterTarget, OutputAction, OutputProfile, OutputState,
    OutputStatus, OutputTarget, SourceEdit,
};
use acheflow_media_api::{MediaCapabilities, workspace::BitrateMode};
use dioxus_native::prelude::*;

mod scenes;
mod settings;
mod sources;
mod studio;
mod telemetry;

pub(crate) use scenes::PrimaryViewportEditor;
use scenes::*;
use settings::*;
pub use sources::*;
use studio::*;
pub(crate) use telemetry::*;

pub(crate) const SECTIONS: [&str; 8] = [
    "Analytics",
    "Sources",
    "Scenes",
    "Mixer",
    "Studio",
    "Chat",
    "Interactive",
    "Settings",
];

pub(crate) fn section_allowed(name: &str) -> bool {
    use crate::server_access::{section_allowed, workspace_editor_visible};
    match name {
        "Analytics" => section_allowed(&[P::StudioView]),
        "Mixer" => {
            workspace_editor_visible() || crate::server_access::allows_all(&P::AUDIO_MONITORING)
        }
        "Sources" | "Scenes" | "Settings" => workspace_editor_visible(),
        "Studio" => crate::live_client::status_visible(),
        "Chat" => section_allowed(&[P::ChatRead, P::ChatSend]),
        "Interactive" => section_allowed(&[P::InteractiveView, P::InteractiveManage]),
        _ => false,
    }
}

#[component]
pub fn Live(
    project: Signal<Workspace>,
    visible: bool,
    mut monitor_tab: Signal<bool>,
    workspace_notices: Element,
) -> Element {
    let client = use_context::<LiveClient>();
    let histories = use_scene_histories(project);
    use_context_provider(|| histories);
    let mut tab = use_signal(|| "Studio");
    let mut separate = use_signal(|| None::<u32>);
    use_context_provider(|| crate::source_settings::SeparateSourcePreview(separate));
    let sections = SECTIONS
        .into_iter()
        .filter(|name| section_allowed(name))
        .collect::<Vec<_>>();
    let selected = if sections.contains(&tab()) {
        tab()
    } else {
        sections.first().copied().unwrap_or_default()
    };
    let source_preview = if section_allowed("Sources") && selected == "Sources" {
        separate()
    } else {
        None
    };
    let showing_source = source_preview.is_some();
    use_effect(use_reactive(
        (&showing_source, &selected),
        move |(showing_source, selected)| {
            let monitored = showing_source || matches!(selected, "Studio" | "Mixer" | "Sources");
            if *monitor_tab.peek() != monitored {
                monitor_tab.set(monitored);
            }
        },
    ));
    use_effect(use_reactive((&visible,), move |(visible,)| {
        if !visible && separate.peek().is_some() {
            separate.set(None);
        }
    }));
    let preview = use_signal(std::collections::HashSet::<u32>::new);
    use_context_provider(|| crate::visual_sources::ChatPreview(preview));
    rsx! {div {class:"live-root",
        nav {class:"subnav",for &name in &sections {
            button {class:if selected==name {"selected"}else{""},onclick:move |_|{separate.set(None);tab.set(name);},{tr(name)}}
        }}
        {workspace_notices}
        LiveNotice {}
        // Keep the mounted tabs in the layout tree when swapping views. Blitz can
        // retain stale layout children if we hide the tree while updating its contents.
        div {class:"live-pages",
            for name in sections {
                div {key:"{name}",class:if visible && !showing_source && selected==name {"tab-scroll active"}else{"tab-scroll"},"aria-hidden":if visible && !showing_source && selected==name {"false"}else{"true"},
                    div {class:if name=="Studio" {"studio-tab-content"}else{"live-content"},
                        if name=="Analytics" {Analytics {}}
                        if name=="Sources" {Sources {key:"{project.read().id}-{project.read().server_url}",project,visible:visible && !showing_source && selected==name}}
                        if name=="Scenes" {Scenes {key:"{project.read().id}-{project.read().server_url}",project,visible:visible && !showing_source && selected==name}}
                        if name=="Mixer" {crate::audio_mixer::AudioMixer {project,visible:visible && !showing_source && selected==name}}
                        if name=="Studio" {Studio {key:"{project.read().id}-{project.read().server_url}",project,visible:visible && !showing_source && selected==name}}
                        if name=="Chat" {
                            StandaloneChat {running:client.chat_docked()}
                        }
                        if name=="Interactive" {crate::interaction::InteractivePage {}}
                        if name=="Settings" {Settings {key:"{project.read().id}-{project.read().server_url}",project}}
                    }
                }
            }
            if visible && let Some(source_id)=source_preview {
                div {class:"tab-scroll active",
                    crate::source_settings::SeparateSourceView {key:"{project.read().id}-{project.read().server_url}-{source_id}",project,source_id}
                }
            }
        }
    }}
}

#[component]
pub(crate) fn StandaloneChat(running: bool) -> Element {
    if running {
        rsx! {p{class:"form-help chat-docked-notice",{tr("Chat is docked beside the active broadcast.")}}}
    } else {
        rsx! {crate::interaction::ChatPanel {}}
    }
}
#[component]
pub(crate) fn Analytics(#[props(default)] hide_notice: bool) -> Element {
    let client = use_context::<LiveClient>();
    let state = if client.owns() {
        client.status.read().clone()
    } else {
        None
    };
    rsx! {
        if !hide_notice {crate::interaction::Notice {}}
        crate::interaction::Audience {}
        LiveCounters {state, running:client.running()}
        crate::traffic::TrafficCharts {}
    }
}

#[component]
pub(crate) fn LiveCounters(state: Option<LiveStatus>, running: bool) -> Element {
    let sources = state
        .as_ref()
        .map(|s| s.sources.iter().filter(|s| s.connected).count())
        .unwrap_or(0);
    let rendered = state
        .as_ref()
        .map(|s| s.formats.iter().map(|f| f.frames).sum::<u64>())
        .unwrap_or(0);
    let outputs = state
        .as_ref()
        .map(|s| {
            s.formats
                .iter()
                .flat_map(|f| &f.outputs)
                .filter(|o| o.state == OutputState::Streaming)
                .count()
        })
        .unwrap_or(0);
    let encoded = state
        .as_ref()
        .map(|s| {
            s.formats
                .iter()
                .flat_map(|f| &f.outputs)
                .map(|o| o.frames)
                .sum::<u64>()
        })
        .unwrap_or(0);
    rsx! {
        div {class:"page-heading",div {h1 {{tr("Analytics")}}p {{tr("Server media worker counters")}}}span {class:"badge",if running {{tr("Running")}}else{{tr("Idle")}}}}
        div {class:"stats",for (label,value) in [("CONNECTED SOURCES",sources.to_string()),("RENDERED FRAMES",rendered.to_string()),("STREAMING OUTPUTS",outputs.to_string()),("ENCODED FRAMES",encoded.to_string())] {
            div {class:"stat",span {class:"stat-label",{tr(label)}}strong {"{value}"}span {class:"stat-detail",{tr("Reported by server")}}}
        }}
    }
}
#[component]
fn SceneInputStatus(project: Signal<Workspace>, orientation: Orientation) -> Element {
    let client = use_context::<LiveClient>();
    let workspace = project.read();
    let scene = workspace
        .scenes
        .iter()
        .find(|s| Some(s.id) == workspace.active(orientation));
    let status = client.status.read();
    let inputs: Vec<_> = scene
        .into_iter()
        .flat_map(|s| &s.layers)
        .map(|layer| layer.source_id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|id| {
            let name = workspace
                .sources
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Missing source".into());
            let visual = workspace
                .sources
                .iter()
                .any(|s| s.id == id && !s.kind.is_video_input());
            let connected = visual
                || status
                    .as_ref()
                    .and_then(|s| s.sources.iter().find(|s| s.id == id))
                    .is_some_and(|s| s.connected && s.frames > 0);
            (name, connected, visual)
        })
        .collect();
    rsx! {div {class:"scene-input-status",
        if inputs.is_empty() {span {{tr("No sources in the selected scene")}}}
        for (name,connected,visual) in inputs {span {class:if connected {"input-connected"}else{"input-waiting"},
            if visual {{trf("{0}: overlay", &[&name])}}else if connected {{trf("{0}: receiving", &[&name])}}else{{trf("{0}: waiting for input · no video", &[&name])}}
        }}
    }}
}
#[component]
pub fn Field(
    label: &'static str,
    value: String,
    change: EventHandler<String>,
    #[props(default = false)] secret: bool,
) -> Element {
    let mut revealed = use_signal(|| false);
    rsx! {div {class:"field",
        label {"{label}",
            if !secret || revealed() {input {r#type:"text","aria-label":label,value:value.clone(),oninput:move |e|change.call(e.value())}}
            else {span {class:"masked-key",if value.is_empty(){{tr("No key configured")}}else{"••••••••"}}}
        }
        if secret {button {class:"key-toggle",onclick:move |_|revealed.set(!revealed()),if revealed(){{tr("Hide key")}}else{{tr("Edit key")}}}}
    }}
}
/// Commit after typing so a saved workspace snapshot cannot overwrite queued keys.
#[component]
pub(crate) fn CommittedName(
    label: &'static str,
    value: String,
    change: EventHandler<String>,
    #[props(default)] max_bytes: Option<usize>,
) -> Element {
    let mut draft = use_signal(|| value.clone());
    let mut displayed = use_signal(|| value.clone());
    let mut applied = use_signal(|| value.clone());
    let mut reset = use_signal(|| 0u32);
    let mut error = use_signal(|| false);
    use_effect(use_reactive((&value,), move |(value,)| {
        if *draft.peek() == *applied.peek() {
            draft.set(value.clone());
            displayed.set(value.clone());
        }
        applied.set(value);
    }));
    let commit = move || {
        let text = draft.peek().trim().to_string();
        let valid = !text.is_empty() && max_bytes.is_none_or(|limit| text.len() <= limit);
        if valid {
            draft.set(text.clone());
            displayed.set(text.clone());
            change.call(text);
        } else {
            draft.set(applied.peek().clone());
            displayed.set(applied.peek().clone());
            reset += 1;
        }
        error.set(!valid);
    };
    rsx! {div {class:"field",label {"{label}",input {key:"{reset}",r#type:"text","aria-label":label,value:{let _=displayed();draft.peek().clone()},"aria-invalid":error().to_string(),
        oninput:move |e|{draft.set(e.value());},onblur:move |_|{let mut commit=commit;commit();},
        onkeydown:move |e|{if e.key()==Key::Named(NamedKey::Enter){e.prevent_default();let mut commit=commit;commit();}}
    }}if error(){
        span {class:"field-error",role:"alert",
            if let Some(limit)=max_bytes {{trf("Use a name with 1–{0} bytes. Kept the previous name.", &[&limit])}}
            else {{tr("Enter a name. Kept the previous name.")}}
        }
    }}}
}
#[component]
pub(crate) fn BitrateFields(
    video: u32,
    audio: u32,
    #[props(default)] disabled: bool,
    change: EventHandler<(u32, u32)>,
) -> Element {
    let total = video.saturating_add(audio);
    rsx! {
        NumberField {label:tr("Stream bitrate / limit (kbps)"),value:total,disabled,min:audio+100,max:audio+100000,change:move |value|change.call((value-audio,audio))}
        NumberField {label:tr("AAC bitrate (kbps)"),value:audio,disabled,min:64.max(total.saturating_sub(100000)),max:320.min(total.saturating_sub(100)),change:move |value|change.call((total-value,value))}
        p {class:"form-help",{trf("Calculated video bitrate: {0} kbps", &[&video])}}
    }
}

#[component]
pub(crate) fn NumberField(
    #[props(default)] disabled: bool,
    label: &'static str,
    value: u32,
    change: EventHandler<u32>,
    #[props(default = 0)] min: u32,
    #[props(default=u32::MAX)] max: u32,
    #[props(default = 1)] step: u32,
) -> Element {
    let mut text = use_signal(|| value.to_string());
    // Keep the native editor's value while typing. Reapplying each oninput
    // snapshot can overwrite later keystrokes already queued by Blitz.
    let mut displayed = use_signal(|| value.to_string());
    let mut reset = use_signal(|| 0u64);
    let mut error = use_signal(|| false);
    let mut applied = use_signal(|| value);
    use_effect(use_reactive((&value,), move |(value,)| {
        if *text.peek() == applied.peek().to_string() {
            text.set(value.to_string());
            displayed.set(value.to_string());
            error.set(false);
        }
        applied.set(value);
    }));
    let commit = move || {
        let number = valid_number(&text.peek(), min, max, step);
        match number {
            Some(number) => {
                text.set(number.to_string());
                displayed.set(number.to_string());
                change.call(number);
            }
            None => {
                text.set(value.to_string());
                displayed.set(value.to_string());
                error.set(true);
                reset += 1;
            }
        }
    };
    rsx! {div {class:"field",label {"{label}",input {disabled,key:"{reset}",r#type:"text",inputmode:"numeric","aria-label":label,value:{let _=displayed();text.peek().clone()},"aria-invalid":error().to_string(),
        oninput:move |e|{text.set(e.value());if *error.peek(){error.set(false);}},
        onblur:move |_| {let mut commit=commit;commit();},
        onkeydown:move |e| {
            if e.key()==Key::Named(NamedKey::Enter) {e.prevent_default();let mut commit=commit;commit();}
            if e.key()==Key::Named(NamedKey::Escape){text.set(value.to_string());displayed.set(value.to_string());error.set(false);reset += 1;}
        }
    }}if error(){span {class:"field-error",role:"alert",{trf("Use {0}–{1}, step {2}. Kept {3}.", &[&min, &max, &step, &value])}}}}}
}

fn valid_number(text: &str, min: u32, max: u32, step: u32) -> Option<u32> {
    let number = text.trim().parse::<u32>().ok()?;
    ((min..=max).contains(&number) && step > 0 && number.is_multiple_of(step)).then_some(number)
}

fn resolution(s: &str) -> Option<Resolution> {
    let (w, h) = s.split_once('x')?;
    Some(Resolution {
        width: w.parse().ok()?,
        height: h.parse().ok()?,
    })
}

#[component]
pub(crate) fn Choice(
    label: &'static str,
    value: String,
    choices: Vec<String>,
    #[props(default)] values: Option<Vec<String>>,
    #[props(default)] localize_options: bool,
    #[props(default)] disabled: bool,
    change: EventHandler<String>,
) -> Element {
    let choices = choices
        .into_iter()
        .enumerate()
        .map(|(i, label)| {
            let key = values
                .as_ref()
                .and_then(|v| v.get(i))
                .cloned()
                .unwrap_or_else(|| label.clone());
            let label = if localize_options {
                tr_text(label)
            } else {
                label
            };
            (key, label)
        })
        .collect::<Vec<_>>();
    rsx! {div {class:"field",span {"{label}"}div {class:"row",role:"group","aria-label":label,
        for (key,label) in choices {button {disabled,class:if value==key {"selected"}else{""},"aria-pressed":(value==key).to_string(),onclick:{let key=key.clone();move |_|change.call(key.clone())},"{label}"}}
    }}}
}

#[cfg(test)]
#[path = "scene_history_tests.rs"]
mod scene_history_tests;

#[cfg(test)]
#[path = "draft_capture_tests.rs"]
mod draft_capture_tests;
