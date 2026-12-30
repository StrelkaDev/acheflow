use crate::{
    audio_input_source::AudioInputSource,
    extension_panel::KeyedPanelSelect,
    live::DeviceInventory,
    localization::{tr, tr_text},
    project::Workspace,
    server_settings::ActionButton,
};
use acheflow_media_api::{
    live::{ApplicationAudioInventory, AudioApplication, LiveStatus},
    visual::SourceKind,
};
use dioxus_native::prelude::*;
use std::collections::HashSet;

type Inventory = DeviceInventory<ApplicationAudioInventory>;
type InventorySnapshot = Option<Result<ApplicationAudioInventory, String>>;

#[component]
pub(crate) fn ApplicationAudioChoices(
    mut project: Signal<Workspace>,
    inventory: Inventory,
    mut refresh: Signal<u32>,
    on_added: EventHandler<u32>,
) -> Element {
    let mut open = use_signal(|| false);
    let snapshot = inventory.read();
    let applications = applications(&snapshot);
    let pending = snapshot.is_none();
    rsx! {
        div {class:"camera-choice",
            ActionButton {id:"application-audio-source-options",expanded:open(),onclick:move |_|{
                open.toggle();
                if open() && !pending {*refresh.write()+=1;}
            },
                strong {{tr("Application audio")}}
                span {{tr("Capture from an app on the server Mac")}}
            }
            if open() {
                div {class:"camera-device-list",
                    {inventory_notice(&snapshot)}
                    if applications.is_empty() && inventory_ready(&snapshot) {
                        p {class:"form-help",role:"status",{tr("No eligible apps are running on the server Mac.")}}
                    }
                    for app in applications {
                        {
                            let added = assigned(&project.read(), &app.bundle_id, None);
                            let label = application_label(applications, app);
                            let app = app.clone();
                            rsx! {ActionButton {key:"{app.bundle_id}",disabled:added,onclick:move |_|{
                                let id = {
                                    let mut workspace=project.write();
                                    if workspace.sources.len()>=8 || assigned(&workspace,&app.bundle_id,None) {return;}
                                    workspace.add_source();
                                    let Some(source)=workspace.sources.last_mut() else {return;};
                                    source.name=app.name.clone();
                                    source.kind=SourceKind::ApplicationAudio{bundle_id:app.bundle_id.clone()};
                                    source.url.clear();
                                    source.key.clear();
                                    source.id
                                };
                                on_added.call(id);
                            },
                                "{label}"
                                if added {span {{tr("Already added")}}}
                            }}
                        }
                    }
                    ActionButton {disabled:pending,onclick:move |_|*refresh.write()+=1,{tr("Refresh applications")}}
                }
            }
        }
    }
}

#[component]
pub(crate) fn ApplicationAudioSources(
    project: Signal<Workspace>,
    inventory: Inventory,
    refresh: Signal<u32>,
    status: Option<LiveStatus>,
    expanded: Signal<HashSet<u32>>,
    visible: bool,
) -> Element {
    let activated = status.as_ref().is_some_and(|status| status.activated);
    rsx! {
        for source in &project.read().sources {
            if let SourceKind::ApplicationAudio {bundle_id}=&source.kind {
                {
                    let id = source.id;
                    let input = status.as_ref().and_then(|status|status.sources.iter().find(|input|input.id==id)).cloned();
                    rsx! {AudioInputSource {key:"application-audio-{id}",project,source:source.clone(),kind:"Application audio",
                        route_hint:"Choose a scene in Live / Mixer and set this app’s send to Program or another bus.",
                        input,activated,visible,expanded,
                        if expanded.read().contains(&id) {
                            ApplicationAudioSettings {project,source_id:id,bundle_id:bundle_id.clone(),inventory,refresh}
                        }
                    }}
                }
            }
        }
    }
}

#[component]
fn ApplicationAudioSettings(
    mut project: Signal<Workspace>,
    source_id: u32,
    bundle_id: String,
    inventory: Inventory,
    mut refresh: Signal<u32>,
) -> Element {
    let snapshot = inventory.read();
    let applications = applications(&snapshot);
    let workspace = project.read();
    let mut options = applications
        .iter()
        .filter(|app| !assigned(&workspace, &app.bundle_id, Some(source_id)))
        .map(|app| (app.bundle_id.clone(), application_label(applications, app)))
        .collect::<Vec<_>>();
    let selected_available = options.iter().any(|(id, _)| id == &bundle_id);
    let mut disabled_options = Vec::new();
    if !options.is_empty() && !selected_available {
        options.insert(
            0,
            (
                bundle_id.clone(),
                tr("Saved application unavailable").into(),
            ),
        );
        disabled_options.push(bundle_id.clone());
    }
    let pending = snapshot.is_none();
    rsx! {
        {inventory_notice(&snapshot)}
        if !options.is_empty() {
            KeyedPanelSelect {label:tr("Application"),value:bundle_id,options,disabled_options,onselect:move |bundle_id:String|{
                let mut workspace = project.write();
                if !assigned(&workspace,&bundle_id,Some(source_id))
                    && let Some(source)=workspace.sources.iter_mut().find(|source|source.id==source_id)
                    && let SourceKind::ApplicationAudio{bundle_id:current}=&mut source.kind
                {
                    *current=bundle_id;
                }
            }}
        } else if inventory_ready(&snapshot) {
            p {class:"form-help",role:"status",{tr("Saved application unavailable")}}
        }
        ActionButton {disabled:pending,onclick:move |_|*refresh.write()+=1,{tr("Refresh applications")}}
    }
}

fn inventory_notice(snapshot: &InventorySnapshot) -> Element {
    let error = match snapshot {
        None => {
            return rsx! {p {class:"form-help",role:"status",{tr("Looking for server applications…")}}};
        }
        Some(Ok(data)) => data.error.as_deref().or_else(|| {
            (!data.supported).then_some(
                "Application audio capture requires macOS 14.2 or later on the media server",
            )
        }),
        Some(Err(error)) => Some(error.as_str()),
    };
    rsx! {
        if let Some(error)=error {
            p {class:"field-error",role:"status",{tr_text(error)}}
        }
    }
}

fn inventory_ready(snapshot: &InventorySnapshot) -> bool {
    matches!(snapshot, Some(Ok(data)) if data.supported && data.error.is_none())
}

fn applications(snapshot: &InventorySnapshot) -> &[AudioApplication] {
    match snapshot {
        Some(Ok(data)) if data.supported && data.error.is_none() => &data.applications,
        _ => &[],
    }
}

fn assigned(workspace: &Workspace, bundle_id: &str, except: Option<u32>) -> bool {
    workspace.sources.iter().any(|source| {
        Some(source.id) != except
            && matches!(&source.kind, SourceKind::ApplicationAudio { bundle_id: id } if id == bundle_id)
    })
}

fn application_label(applications: &[AudioApplication], app: &AudioApplication) -> String {
    if applications
        .iter()
        .any(|other| other.bundle_id != app.bundle_id && other.name == app.name)
    {
        format!("{} · {}", app.name, app.bundle_id)
    } else {
        app.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{localization::Language, visual_sources::IndicatorSettings};
    use blitz_dom::{Document, DocumentConfig};
    use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
    use dioxus_native::DioxusDocument;
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Harness {
        project: Cell<Option<Signal<Workspace>>>,
        inventory: Cell<Option<Signal<InventorySnapshot>>>,
        language: Cell<Option<Signal<Language>>>,
        indicator: Cell<Option<Signal<Option<u32>>>>,
    }

    fn app() -> Element {
        let harness = use_context::<Rc<Harness>>();
        let project = use_signal(Workspace::default);
        let mut expanded = use_signal(HashSet::new);
        let language = use_signal(|| Language::En);
        let active_language = use_memo(move || *language.read());
        use_context_provider(|| active_language);
        let indicator = use_signal(|| None::<u32>);
        let result = use_signal(|| {
            Some(Ok(ApplicationAudioInventory {
                supported: false,
                applications: Vec::new(),
                error: None,
            }))
        });
        harness.project.set(Some(project));
        harness.inventory.set(Some(result));
        harness.language.set(Some(language));
        harness.indicator.set(Some(indicator));
        let inventory = use_memo(move || result.read().clone());
        let refresh = use_signal(|| 0u32);
        rsx! {
            ApplicationAudioChoices {project,inventory,refresh,on_added:move |id|{expanded.write().insert(id);}}
            ApplicationAudioSources {project,inventory,refresh,expanded,visible:false}
            if let Some(source_id)=indicator() {
                div {id:"test-indicator-settings",IndicatorSettings {project,source_id}}
            }
        }
    }

    fn settle(doc: &mut DioxusDocument) {
        for _ in 0..40 {
            if !doc.poll(None) {
                doc.inner.borrow_mut().resolve(0.);
                return;
            }
        }
        panic!("application audio UI did not settle");
    }

    fn press_enter(doc: &mut DioxusDocument, selector: &str, text: &str) {
        let id = {
            let dom = doc.inner.borrow();
            dom.query_selector_all(selector)
                .unwrap()
                .into_iter()
                .find(|id| dom.get_node(*id).unwrap().text_content().contains(text))
                .unwrap()
        };
        doc.inner.borrow_mut().set_focus_to(id);
        doc.handle_ui_event(UiEvent::KeyDown(BlitzKeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: Code::Enter,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        }));
        settle(doc);
    }

    #[tokio::test]
    async fn application_picker_rebinds_by_bundle_id_with_duplicate_display_names() {
        let harness = Rc::new(Harness::default());
        let mut doc = DioxusDocument::new(
            VirtualDom::new(app).with_root_context(harness.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        press_enter(&mut doc, "#application-audio-source-options", "");
        assert!(
            doc.inner
                .borrow()
                .root_element()
                .text_content()
                .contains("macOS 14.2")
        );

        let first = AudioApplication {
            bundle_id: "com.example.player.one".into(),
            name: "Player".into(),
        };
        let second = AudioApplication {
            bundle_id: "com.example.player.two".into(),
            name: "Player".into(),
        };
        let mut inventory = harness.inventory.get().unwrap();
        inventory.set(Some(Ok(ApplicationAudioInventory {
            supported: true,
            applications: vec![first.clone(), second.clone()],
            error: None,
        })));
        settle(&mut doc);
        press_enter(&mut doc, ".camera-device-list button", &first.bundle_id);
        let project = harness.project.get().unwrap();
        let selected = |expected: &str| {
            let workspace = project.peek();
            assert_eq!(workspace.sources.len(), 1);
            assert_eq!(workspace.sources[0].name, "Player");
            assert_eq!(
                workspace.sources[0].kind,
                SourceKind::ApplicationAudio {
                    bundle_id: expected.into()
                }
            );
        };
        selected(&first.bundle_id);
        assert!(
            doc.inner
                .borrow()
                .root_element()
                .text_content()
                .contains("Already added")
        );

        inventory.set(Some(Ok(ApplicationAudioInventory {
            supported: true,
            applications: vec![second.clone()],
            error: None,
        })));
        settle(&mut doc);
        selected(&first.bundle_id);
        press_enter(
            &mut doc,
            ".extension-select-toggle",
            "Saved application unavailable",
        );
        press_enter(&mut doc, ".extension-select-options button", "Player");
        selected(&second.bundle_id);

        let mut project = project;
        let (audio_id, indicator_id) = {
            let mut workspace = project.write();
            let audio_id = workspace.sources[0].id;
            workspace.add_source();
            let indicator = workspace.sources.last_mut().unwrap();
            indicator.kind = SourceKind::AudioIndicator(Default::default());
            (audio_id, indicator.id)
        };
        harness.indicator.get().unwrap().set(Some(indicator_id));
        harness.language.get().unwrap().set(Language::Ru);
        settle(&mut doc);
        press_enter(
            &mut doc,
            "#test-indicator-settings .extension-select-toggle",
            "Вход не выбран",
        );
        press_enter(
            &mut doc,
            "#test-indicator-settings .extension-select-options button",
            "Player",
        );
        assert!(matches!(
            &project.peek().sources[1].kind,
            SourceKind::AudioIndicator(config)
                if config.audio_source_id == Some(audio_id) && config.track_id == 0
        ));
        let ui = doc.inner.borrow().root_element().text_content();
        assert!(ui.contains("Звук приложения"));
        assert!(ui.contains("Обновить приложения"));
        assert!(!ui.contains("Номер аудиодорожки"));
    }
}
