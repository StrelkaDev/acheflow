//! Host-rendered extension panels shared by native and web clients.
use crate::localization::{tr, tr_text, trf};
use acheflow_extension_api::{ExtensionPanel, PanelWidget};
use acheflow_media_api::control::ControlAction;
use dioxus_native::prelude::*;

#[component]
pub(crate) fn PanelSelect(
    label: String,
    value: String,
    options: Vec<String>,
    onselect: Callback<String>,
) -> Element {
    rsx! {KeyedPanelSelect {
        label,
        value,
        options:options.into_iter().map(|label| (label.clone(), label)).collect::<Vec<_>>(),
        onselect,
    }}
}

#[component]
pub(crate) fn KeyedPanelSelect(
    label: String,
    value: String,
    options: Vec<(String, String)>,
    onselect: Callback<String>,
    #[props(default)] disabled_options: Vec<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let selected_label = options.iter().find(|(key, _)| *key == value).map_or_else(
        || {
            if value.is_empty() {
                tr("Choose a broadcast")
            } else {
                value.as_str()
            }
        },
        |(_, label)| label,
    );
    rsx! {div{class:"extension-select field",
        span{"{label}"}
        button{class:"extension-select-toggle","aria-label":label.clone(),"aria-haspopup":"listbox","aria-expanded":open().to_string(),
            onclick:move|_|open.toggle(),
            onkeydown:move |event| match event.key() {
                Key::Named(NamedKey::Enter) => {event.prevent_default();open.toggle();},
                Key::Character(key) if key == " " => {event.prevent_default();open.toggle();},
                Key::Named(NamedKey::Escape) => open.set(false),
                _ => {}
            },
            "{selected_label}"span{" ▾"}
        }
        if open(){div{class:"extension-select-options",role:"listbox","aria-label":label.clone(),
            for (key, option) in options {
            {let disabled=disabled_options.contains(&key); rsx! {button{role:"option",disabled,"aria-selected":(key==value).to_string(),
                onclick:{let key=key.clone();move|_|{if !disabled {open.set(false);onselect.call(key.clone());}}},
                onkeydown:move|event|{
                    if !disabled && (event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into())){
                        event.prevent_default();open.set(false);onselect.call(key.clone());
                    }else if event.key()==Key::Named(NamedKey::Escape){open.set(false);}
                },
                "{option}"
            }}}}
        }}
    }}
}

pub fn render(panel: &ExtensionPanel) -> Element {
    rsx! { ExtensionPanelView { panel:panel.clone() } }
}
#[component]
fn ExtensionPanelView(panel: ExtensionPanel) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    rsx! {
        div { class:"extension-panel", key:"{panel.extension_id}",
            h3 {{tr_text(&panel.title)}}
            div {class:"extension-content",
                for widget in panel.widgets.clone() {{render_widget(widget,panel.extension_id.clone(),client)}}
            }
        }
    }
}

fn render_widget(
    widget: PanelWidget,
    extension: String,
    client: crate::control_client::ControlClient,
) -> Element {
    let action_disabled = (client.busy)()
        || !crate::server_access::allows_all(
            &acheflow_media_api::access::Permission::EXTENSION_PANEL_ACTION,
        );
    match widget {
        PanelWidget::Row { widgets } => {
            rsx! {div{class:"extension-action-row",for widget in widgets{{render_widget(widget,extension.clone(),client)}}}}
        }
        PanelWidget::Disclosure { label, widgets } => {
            rsx! {PanelDisclosure{label,widgets,render:Callback::new(move|widget|render_widget(widget,extension.clone(),client))}}
        }

        PanelWidget::SecretInput { .. } => {
            rsx! {p{class:"form-help",{tr("Credentials can only be entered in a local client extension.")}}}
        }
        PanelWidget::SettingInput { .. } => {
            rsx! {p{class:"form-help",{tr("Application settings belong to a local client extension.")}}}
        }
        PanelWidget::Label { text } => rsx! {p{{tr_text(&text)}}},
        PanelWidget::Link { label, url } => {
            rsx! {a{href:url,target:"_blank",rel:"noopener noreferrer",{tr_text(&label)}}}
        }
        PanelWidget::Metric { label, value } => {
            rsx! {div{class:"extension-metric",span{{tr_text(&label)}}strong{"{value}"}}}
        }
        PanelWidget::CopyText { label, value } => rsx! {CopyText{label,value}},
        PanelWidget::Button {
            id,
            label,
            primary,
            requires,
        } => {
            rsx! {button{class:if primary{"primary"}else{""},disabled:action_disabled || !requires.is_empty(),onclick:move |_|client.command(ControlAction::ExtensionEvent{id:extension.clone(),action_id:id.clone(),value:String::new(),config:None}),{tr_text(&label)}}}
        }
        PanelWidget::TextInput { id, label, value } => {
            rsx! {label{class:"field",span{{tr_text(&label)}}input{value:"{value}",maxlength:8192,disabled:action_disabled,onchange:move |e|client.command(ControlAction::ExtensionEvent{id:extension.clone(),action_id:id.clone(),value:e.value(),config:None})}}}
        }
        PanelWidget::SettingOptions { .. } => rsx! {},
        PanelWidget::Select {
            id,
            label,
            value,
            options,
        } => {
            rsx! {div{class:"field",span{{tr_text(&label)}}div{class:"row",role:"group","aria-label":label.clone(),for option in options{button{class:if value==option{"selected"}else{""},disabled:action_disabled,onclick:{let extension=extension.clone();let id=id.clone();let option=option.clone();move |_|client.command(ControlAction::ExtensionEvent{id:extension.clone(),action_id:id.clone(),value:option.clone(),config:None})},"{option}"}}}}}
        }
    }
}

#[component]
pub(crate) fn CopyText(label: String, value: String) -> Element {
    let mut copied = use_signal(|| None::<String>);
    let mut error = use_signal(String::new);
    let copy_value = value.clone();
    let copy = Callback::new(move |()| {
        let value = copy_value.clone();
        spawn(async move {
            match copy_text(&value).await {
                Ok(()) => {
                    copied.set(Some(value));
                    error.set(String::new());
                }
                Err(reason) => {
                    copied.set(None);
                    error.set(reason);
                }
            }
        });
    });
    rsx! {div{class:"extension-copy-field",
        label{class:"field",span{{tr_text(&label)}}input{r#type:"text",readonly:true,value:value.clone()}},
        button{class:"local-extension-action","aria-label":trf("Copy {0}", &[&label]),onclick:move|_|copy.call(()),
            onkeydown:move|event|{if event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into()){event.prevent_default();copy.call(());}},
            if copied.read().as_ref()==Some(&value){{tr("Copied")}}else{{tr("Copy")}}},
        if !error().is_empty(){p{class:"field-error",role:"alert",{tr_text(error())}}}
    }}
}

async fn copy_text(text: &str) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        let window = web_sys::window()
            .ok_or("Browser clipboard is unavailable. Select the address to copy it manually.")?;
        wasm_bindgen_futures::JsFuture::from(window.navigator().clipboard().write_text(text))
            .await
            .map(|_| ())
            .map_err(|_| {
                "Clipboard request was denied. Select the address to copy it manually.".into()
            })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        try_consume_context::<std::sync::Arc<dyn blitz_traits::shell::ShellProvider>>()
            .ok_or_else(|| {
                "Clipboard is unavailable. Select the address to copy it manually.".to_owned()
            })?
            .set_clipboard_text(text.to_owned())
            .map_err(|_| "Clipboard request failed. Select the address to copy it manually.".into())
    }
}
#[component]
pub(crate) fn PanelDisclosure(
    label: String,
    widgets: Vec<PanelWidget>,
    render: Callback<PanelWidget, Element>,
) -> Element {
    let mut open = use_signal(|| false);
    rsx! {div{class:"extension-disclosure",
        button{class:"extension-disclosure-toggle","aria-expanded":open().to_string(),
            onclick:move|_|{let current=open();open.set(!current);},
            onkeydown:move|event|{if event.key()==Key::Named(NamedKey::Enter)||event.key()==Key::Character(" ".into()){event.prevent_default();let current=open();open.set(!current);}},
            span{{tr_text(&label)}}span{class:"extension-disclosure-caret","aria-hidden":"true",if open(){"−"}else{"+"}}
        }
        if open(){div{class:"extension-disclosure-content",for widget in widgets{{render.call(widget)}}}}
    }}
}
